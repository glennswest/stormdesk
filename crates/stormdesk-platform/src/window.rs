//! One Slint window as an xdg-shell toplevel, drawn by Slint's software renderer into wl_shm
//! buffers.
//!
//! The window draws its own frame (title bar with minimize, maximize and close, and borders to
//! resize by) when the compositor leaves decorations to the client, unless the Slint window asks
//! for none (`no-frame`) (#71). It draws at the compositor's preferred scale, fractional ones
//! through a viewport (#72).

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::{Rc, Weak};
use std::time::Duration;

use i_slint_core::cursor::{MouseCursorHandling, MouseCursorInner};
use i_slint_core::items::BuiltInMouseCursor;
use i_slint_core::window::{
    DragRequest, InputMethodProperties, InputMethodRequest, WindowAdapterInternal, WindowInner,
};
use slint::platform::software_renderer::{
    PremultipliedRgbaColor, RepaintBufferType, SoftwareRenderer,
};
use slint::platform::{Renderer, WindowAdapter, WindowEvent, WindowProperties};
use slint::{LogicalSize, PhysicalSize, PlatformError, WindowSize};
use smithay_client_toolkit::reexports::csd_frame::{
    DecorationsFrame, FrameAction, FrameClick, ResizeEdge as FrameEdge, WindowState,
};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport;
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
use smithay_client_toolkit::seat::pointer::CursorIcon;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgSurface;
use smithay_client_toolkit::shell::xdg::fallback_frame::FallbackFrame;
use smithay_client_toolkit::shell::xdg::window::{
    DecorationMode, Window as XdgWindow, WindowConfigure, WindowDecorations,
};
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::SlotPool;
use tracing::{debug, warn};
use wayland_client::Proxy as _;
use wayland_client::protocol::{wl_seat::WlSeat, wl_shm, wl_surface::WlSurface};

use crate::access::{self, Access, Request};
use crate::cursor::{Cursor, Picture};
use crate::title::Title;
use crate::{App, Shared};

/// The frame drawn around the window when the compositor draws none.
type Frame = FallbackFrame<App>;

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
    scale: Cell<f32>,
    /// The fractional-scale object and viewport, where the compositor offers them: the buffer is
    /// then drawn at the exact scale and shown at the logical size.
    fractional: RefCell<Option<(WpFractionalScaleV1, WpViewport)>>,
    /// The frame, while the window draws its own (#71).
    frame: RefCell<Option<Frame>>,
    /// The title in the frame's title bar (#77), with the frame.
    title: RefCell<Option<Title>>,
    /// Whether the Slint window asks for no frame.
    no_frame: Cell<bool>,
    preferred: Cell<(u32, u32)>,
    configured: Cell<bool>,
    dirty: Cell<bool>,
    /// What the window properties ask for, and what the compositor was last sent.
    pending: RefCell<Requested>,
    requested: RefCell<Requested>,
    cursor: RefCell<Cursor>,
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
                scale: Cell::new(1.0),
                fractional: RefCell::new(None),
                frame: RefCell::new(None),
                title: RefCell::new(None),
                no_frame: Cell::new(false),
                preferred: Cell::new((0, 0)),
                configured: Cell::new(false),
                dirty: Cell::new(true),
                pending: RefCell::new(Requested::default()),
                requested: RefCell::new(Requested::default()),
                cursor: RefCell::new(Cursor::Shape(Shape::Default)),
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
        let scale = self.scale.get();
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

    pub(crate) fn cursor(&self) -> Cursor {
        self.cursor.borrow().clone()
    }

    pub(crate) fn window(&self) -> &slint::Window {
        &self.window
    }

    /// The compositor's configure: who draws the frame, the window's state, and the size to use
    /// if it chose one (frame included).
    pub(crate) fn configure(&self, configure: &WindowConfigure, shm: &Shm) {
        let framed = configure.decoration_mode == DecorationMode::Client && !self.no_frame.get();
        self.set_framed(framed, shm);
        let size = {
            let mut frame = self.frame.borrow_mut();
            if let Some(frame) = frame.as_mut() {
                frame.update_state(configure.state);
                frame.update_wm_capabilities(configure.capabilities);
            }
            if let Some(title) = self.title.borrow_mut().as_mut() {
                title.set_active(configure.state.contains(WindowState::ACTIVATED));
            }
            match (configure.new_size, frame.as_ref()) {
                ((Some(w), Some(h)), Some(frame)) => frame.subtract_borders(w, h),
                ((w, h), _) => (w, h),
            }
        };
        let current = self.logical.get();
        let fallback = if current.0 > 0 && current.1 > 0 {
            current
        } else {
            self.initial_size()
        };
        let size = (
            size.0.map_or(fallback.0, NonZeroU32::get),
            size.1.map_or(fallback.1, NonZeroU32::get),
        );
        self.configured.set(true);
        if size != current {
            self.resize(size);
        } else {
            self.place();
        }
        self.dirty.set(true);
    }

    /// Make or drop the frame.
    fn set_framed(&self, framed: bool, shm: &Shm) {
        let mut frame = self.frame.borrow_mut();
        if framed == frame.is_some() {
            return;
        }
        if !framed {
            self.title.borrow_mut().take();
            if let Some(mut f) = frame.take() {
                f.set_hidden(true);
            }
            return;
        }
        let xdg = self.xdg.borrow();
        let (Some(subcompositor), Some(xdg)) = (&self.shared.subcompositor, xdg.as_ref()) else {
            return;
        };
        match FallbackFrame::new(xdg, shm, subcompositor.clone(), self.shared.qh.clone()) {
            Ok(mut f) => {
                f.set_scaling_factor(f64::from(self.scale.get()));
                let title = self.pending.borrow().title.clone();
                f.set_title(title.clone());
                *frame = Some(f);
                // Made after the frame, so it lies above the title bar.
                let mut made = Title::new(&self.shared, xdg.wl_surface(), &title);
                if let Some(t) = made.as_mut() {
                    t.set_scale(self.scale.get());
                    t.set_width(self.logical.get().0);
                }
                *self.title.borrow_mut() = made;
            }
            Err(e) => warn!(%e, "no window frame"),
        }
    }

    /// Tell the compositor where the window is within its surfaces: the frame and the content.
    fn place(&self) {
        let (w, h) = self.logical.get();
        if let Some(title) = self.title.borrow_mut().as_mut() {
            title.set_width(w);
        }
        let mut frame = self.frame.borrow_mut();
        let ((x, y), (gw, gh)) = match frame.as_mut() {
            Some(frame) => {
                if let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h)) {
                    frame.resize(nw, nh);
                }
                (frame.location(), frame.add_borders(w, h))
            }
            None => ((0, 0), (w, h)),
        };
        if let Some(xdg) = self.xdg.borrow().as_ref() {
            xdg.xdg_surface().set_window_geometry(
                x,
                y,
                i32::try_from(gw).unwrap_or(i32::MAX),
                i32::try_from(gh).unwrap_or(i32::MAX),
            );
        }
    }

    /// The pointer moved over one of this window's frame surfaces. Returns the cursor the frame
    /// wants there, or `None` if `surface` is not part of this frame.
    pub(crate) fn frame_pointer(&self, surface: &WlSurface, at: (f64, f64)) -> Option<CursorIcon> {
        let mut frame = self.frame.borrow_mut();
        frame
            .as_mut()?
            .click_point_moved(Duration::ZERO, &surface.id(), at.0, at.1)
    }

    /// The pointer left the frame.
    pub(crate) fn frame_left(&self) {
        if let Some(frame) = self.frame.borrow_mut().as_mut() {
            frame.click_point_left();
        }
    }

    /// A button pressed or released over the frame: do what the frame says.
    pub(crate) fn frame_click(&self, button: u32, pressed: bool, seat: &WlSeat, serial: u32) {
        let click = match button {
            0x110 => FrameClick::Normal,
            0x111 => FrameClick::Alternate,
            _ => return,
        };
        let action = match self.frame.borrow_mut().as_mut() {
            Some(frame) => frame.on_click(Duration::ZERO, click, pressed),
            None => return,
        };
        debug!(?action, "the frame's answer to a click");
        let Some(action) = action else {
            return;
        };
        if matches!(action, FrameAction::Close) {
            self.dispatch(WindowEvent::CloseRequested);
            return;
        }
        let xdg = self.xdg.borrow();
        let Some(xdg) = xdg.as_ref() else {
            return;
        };
        match action {
            FrameAction::Minimize => xdg.set_minimized(),
            FrameAction::Maximize => xdg.set_maximized(),
            FrameAction::UnMaximize => xdg.unset_maximized(),
            FrameAction::Move => xdg.move_(seat, serial),
            FrameAction::Resize(edge) => xdg.resize(seat, serial, resize_edge(edge)),
            FrameAction::ShowMenu(x, y) => xdg.show_window_menu(seat, serial, (x, y)),
            _ => {}
        }
    }

    fn initial_size(&self) -> (u32, u32) {
        match self.preferred.get() {
            (w, h) if w > 0 && h > 0 => (w, h),
            _ => FALLBACK_SIZE,
        }
    }

    fn resize(&self, (w, h): (u32, u32)) {
        self.logical.set((w, h));
        self.place();
        self.dispatch(WindowEvent::Resized {
            size: LogicalSize::new(w as f32, h as f32),
        });
        self.dirty.set(true);
    }

    /// The compositor's integer scale for the window's surface. Ignored where the fractional
    /// scale is known instead.
    pub(crate) fn set_integer_scale(&self, scale: u32) {
        if self.fractional.borrow().is_none() {
            self.set_scale(scale.max(1) as f32);
        }
    }

    /// The scale the window is drawn at changed.
    pub(crate) fn set_scale(&self, scale: f32) {
        if scale.is_nan() || scale <= 0.0 || scale == self.scale.get() {
            return;
        }
        self.scale.set(scale);
        if let Some(frame) = self.frame.borrow_mut().as_mut() {
            frame.set_scaling_factor(f64::from(scale));
        }
        if let Some(title) = self.title.borrow_mut().as_mut() {
            title.set_scale(scale);
        }
        self.dispatch(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        self.dirty.set(true);
    }

    /// Draw and commit a frame if the window has changed since the last one. Returns whether it
    /// drew.
    pub(crate) fn draw(&self, shm: &Shm) -> bool {
        if !self.configured.get() {
            return false;
        }
        let frame_synced = self.draw_frame(shm);
        if !self.dirty.replace(false) {
            if frame_synced && let Some(xdg) = self.xdg.borrow().as_ref() {
                xdg.commit();
            }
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
        // A fractional scale draws the buffer at the exact size and has the viewport show it at
        // the logical size; an integer one says how many pixels make a logical pixel.
        match self.fractional.borrow().as_ref() {
            Some((_, viewport)) => {
                let (lw, lh) = self.logical.get();
                surface.set_buffer_scale(1);
                viewport.set_destination(
                    i32::try_from(lw).unwrap_or(i32::MAX),
                    i32::try_from(lh).unwrap_or(i32::MAX),
                );
            }
            None => surface.set_buffer_scale(self.scale.get().round().max(1.0) as i32),
        }
        surface.damage_buffer(0, 0, wi, hi);
        if let Err(e) = buffer.attach_to(surface) {
            warn!(?e, "attaching the window frame");
            return false;
        }
        xdg.commit();
        true
    }

    /// Draw the frame if it changed. Returns whether the window must be committed for it to show.
    fn draw_frame(&self, shm: &Shm) -> bool {
        let frame = match self.frame.borrow_mut().as_mut() {
            Some(frame) if frame.is_dirty() && !frame.is_hidden() => frame.draw(),
            _ => false,
        };
        let title = self
            .title
            .borrow_mut()
            .as_mut()
            .is_some_and(|t| t.draw(shm));
        frame || title
    }

    fn show(&self) {
        if self.xdg.borrow().is_some() {
            return;
        }
        let surface = self.shared.compositor.create_surface(&self.shared.qh);
        if let (Some(manager), Some(viewporter)) =
            (&self.shared.fractional_scale, &self.shared.viewporter)
        {
            let fractional = manager.get_fractional_scale(&surface, &self.shared.qh, self.id);
            let viewport = viewporter.get_viewport(&surface, &self.shared.qh, ());
            *self.fractional.borrow_mut() = Some((fractional, viewport));
        }
        // A window without a frame (Slint's `no-frame`) asks that nobody draw one; the others
        // ask the compositor to (COMP-003), and draw their own if it leaves it to them.
        let decorations = if self.no_frame.get() {
            WindowDecorations::RequestClient
        } else {
            WindowDecorations::RequestServer
        };
        let xdg = self
            .shared
            .xdg_shell
            .create_window(surface, decorations, &self.shared.qh);
        xdg.set_app_id(self.shared.app_id.clone());
        if let Some((activation, token)) = self.shared.activation.borrow_mut().take() {
            activation.activate(token, xdg.wl_surface());
        }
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
        self.title.borrow_mut().take();
        if let Some(mut frame) = self.frame.borrow_mut().take() {
            frame.set_hidden(true);
        }
        if let Some((fractional, viewport)) = self.fractional.borrow_mut().take() {
            fractional.destroy();
            viewport.destroy();
        }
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
            if let Some(frame) = self.frame.borrow_mut().as_mut() {
                frame.set_title(pending.title.clone());
            }
            if let Some(title) = self.title.borrow_mut().as_mut() {
                title.set_title(&pending.title);
            }
        }
        // The compositor's limits are on the whole window, frame included.
        let outer = |size: Option<(u32, u32)>| {
            size.map(|(w, h)| match self.frame.borrow().as_ref() {
                Some(frame) => frame.add_borders(w, h),
                None => (w, h),
            })
        };
        if pending.min != sent.min {
            xdg.set_min_size(outer(pending.min));
        }
        if pending.max != sent.max {
            xdg.set_max_size(outer(pending.max));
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

/// The xdg-shell edge for a frame's resize edge.
fn resize_edge(edge: FrameEdge) -> ResizeEdge {
    match edge {
        FrameEdge::Top => ResizeEdge::Top,
        FrameEdge::Bottom => ResizeEdge::Bottom,
        FrameEdge::Left => ResizeEdge::Left,
        FrameEdge::Right => ResizeEdge::Right,
        FrameEdge::TopLeft => ResizeEdge::TopLeft,
        FrameEdge::TopRight => ResizeEdge::TopRight,
        FrameEdge::BottomLeft => ResizeEdge::BottomLeft,
        FrameEdge::BottomRight => ResizeEdge::BottomRight,
        _ => ResizeEdge::None,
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
        let logical = size.to_logical(self.scale.get());
        let size = (logical.width.ceil() as u32, logical.height.ceil() as u32);
        if size.0 > 0 && size.1 > 0 && size != self.logical.get() {
            self.resize(size);
        }
    }

    fn size(&self) -> PhysicalSize {
        let (w, h) = self.logical.get();
        let scale = self.scale.get();
        let px = |l: u32| (l as f32 * scale).round() as u32;
        PhysicalSize::new(px(w), px(h))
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
        if let Some(item) = WindowInner::from_pub(&self.window).window_item() {
            let no_frame = item.as_pin_ref().no_frame();
            if self.no_frame.replace(no_frame) != no_frame
                && let Some(xdg) = self.xdg.borrow().as_ref()
            {
                xdg.request_decoration_mode(Some(if no_frame {
                    DecorationMode::Client
                } else {
                    DecorationMode::Server
                }));
            }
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
            MouseCursorInner::BuiltIn(c) => shape(c).map_or(Cursor::Hidden, Cursor::Shape),
            MouseCursorInner::CustomMouseCursor {
                image,
                hotspot_x,
                hotspot_y,
            } => match Picture::from_image(&image) {
                Some(p) => Cursor::Image(p, (hotspot_x, hotspot_y)),
                None => Cursor::Shape(Shape::Default),
            },
            _ => Cursor::Shape(Shape::Default),
        };
        *self.cursor.borrow_mut() = wanted.clone();
        if let Some(xdg) = self.xdg.borrow().as_ref() {
            self.shared.set_cursor(xdg.wl_surface(), &wanted);
        }
        MouseCursorHandling::Platform
    }

    fn start_drag(&self, request: &DragRequest) -> bool {
        let xdg = self.xdg.borrow();
        let Some(xdg) = xdg.as_ref() else {
            return false;
        };
        crate::dnd::start(&self.shared, self, xdg.wl_surface(), request)
    }

    fn start_window_move(&self) {
        let seat = self.shared.pointer.borrow().seat.clone();
        let serial = self.shared.clipboard.borrow().serial();
        if let (Some(xdg), Some(seat)) = (self.xdg.borrow().as_ref(), seat) {
            xdg.move_(&seat, serial);
        }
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
