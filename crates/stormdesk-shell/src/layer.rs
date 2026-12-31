//! The panel as wlr-layer-shell surfaces (PANEL-001; spike #3): one on each output (PANEL-010,
//! #67), made when the output appears and dropped when it goes, each sized to its own output.
//!
//! Slint has no layer-shell backend, so the shell brings its own Slint platform: Slint's software
//! renderer draws each panel into a [`MinimalSoftwareWindow`] of its own, and this module puts
//! each frame in a wl_shm buffer on a layer surface anchored to the bottom edge, 40 logical px
//! tall, with an
//! exclusive zone of the same height (PANEL-001), or to the edge and height the settings give
//! (#56), which can change while it runs. Pointer input from the compositor goes back to Slint as
//! window events.
//!
//! It draws at its output's scale, fractional ones included (fractional-scale-v1 with a
//! viewport; #7): scale × logical pixels, shown at its logical size, so it stays sharp on
//! high-DPI monitors.
//!
//! The window list's menus (WLIST-003, WLIST-005) are overlay surfaces of their own covering the
//! panel's output, closed by a click outside the menu or Esc (PANEL-008). The panel takes the
//! keyboard when the compositor gives it (Super+Alt+P, PANEL-009): arrows move between its items,
//! Enter activates one, the menu key opens a window-list button's menu, Esc gives the keyboard
//! back. Keys are read with the compositor's keymap (`stormdesk_platform::keys`).
//!
//! Slint's platform is per thread: [`run`] installs this module's platform on the calling thread,
//! so it must run on a thread that has not used Slint yet.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{LogicalPosition, PhysicalSize, PlatformError};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop::channel;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, registry_handlers,
};
use stormdesk_platform::keys::Keyboard;
use stormdesk_proto::PANEL_NAMESPACE;
use stormdesk_proto::ipc::CompositorToShell;
use tracing::{debug, warn};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

use crate::menu::MenuView;
use crate::panel::{self, MenuRequest, PanelHandle, PanelOptions, Shared, Wiring};
use crate::settings::{Edge, ShellSettings};

/// The layer-shell namespace of the panel surface.
pub const NAMESPACE: &str = PANEL_NAMESPACE;

/// Errors running the panel on layer-shell.
#[derive(Debug, thiserror::Error)]
pub enum LayerError {
    /// The compositor does not offer zwlr_layer_shell_v1; the caller can fall back to a window.
    #[error("the compositor does not offer wlr-layer-shell")]
    NoLayerShell,
    #[error("wayland: {0}")]
    Wayland(String),
    #[error("slint: {0}")]
    Slint(#[from] PlatformError),
    #[error("this thread already has a Slint platform")]
    PlatformAlreadySet,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn wl(e: impl std::fmt::Display) -> LayerError {
    LayerError::Wayland(e.to_string())
}

/// Sends settings to a running panel (see [`settings_channel`]).
pub type SettingsSender = channel::Sender<ShellSettings>;
/// The panel's end of [`settings_channel`], handed to [`run`].
pub type SettingsReceiver = channel::Channel<ShellSettings>;

/// A channel for settings changes; the sender can live on any thread.
pub fn settings_channel() -> (SettingsSender, SettingsReceiver) {
    channel::channel()
}

/// Anchor, size and exclusive zone for `settings`: the full length of the edge, and the panel's
/// height across it (its width on a left or right edge, PANEL-006).
fn place(layer: &LayerSurface, settings: &ShellSettings) {
    let h = settings.panel_height;
    let (anchor, size) = match settings.edge {
        Edge::Bottom => (Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT, (0, h)),
        Edge::Top => (Anchor::TOP | Anchor::LEFT | Anchor::RIGHT, (0, h)),
        Edge::Left => (Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM, (h, 0)),
        Edge::Right => (Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM, (h, 0)),
    };
    layer.set_anchor(anchor);
    layer.set_size(size.0, size.1);
    layer.set_exclusive_zone(i32::try_from(settings.panel_height).unwrap_or(i32::MAX));
}

/// Slint platform for the panels: each new Slint window is a [`MinimalSoftwareWindow`], kept for
/// the panel that asked for it.
struct LayerPlatform {
    made: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    start: Instant,
}

impl Platform for LayerPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        *self.made.borrow_mut() = Some(window.clone());
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

/// Linux input event codes (BTN_LEFT, BTN_RIGHT, BTN_MIDDLE) as Slint buttons.
pub fn slint_button(code: u32) -> PointerEventButton {
    match code {
        0x110 => PointerEventButton::Left,
        0x111 => PointerEventButton::Right,
        0x112 => PointerEventButton::Middle,
        _ => PointerEventButton::Other,
    }
}

/// A Wayland pointer event as the Slint window event it means.
pub fn slint_event(position: (f64, f64), kind: &PointerEventKind) -> WindowEvent {
    let position = LogicalPosition::new(position.0 as f32, position.1 as f32);
    match kind {
        PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
            WindowEvent::PointerMoved { position }
        }
        PointerEventKind::Leave { .. } => WindowEvent::PointerExited,
        PointerEventKind::Press { button, .. } => WindowEvent::PointerPressed {
            position,
            button: slint_button(*button),
        },
        PointerEventKind::Release { button, .. } => WindowEvent::PointerReleased {
            position,
            button: slint_button(*button),
        },
        // Wayland scrolls down with positive values; Slint scrolls the content down with
        // positive deltas, which is scrolling up.
        PointerEventKind::Axis {
            horizontal,
            vertical,
            ..
        } => WindowEvent::PointerScrolled {
            position,
            delta_x: -horizontal.absolute as f32,
            delta_y: -vertical.absolute as f32,
        },
    }
}

/// A layer surface Slint draws into: a panel or a menu.
struct Canvas {
    /// Names the surface to its fractional-scale object.
    id: u32,
    layer: LayerSurface,
    window: Rc<MinimalSoftwareWindow>,
    pool: SlotPool,
    pixels: Vec<PremultipliedRgbaColor>,
    /// The size the compositor configured, in logical pixels.
    size: (u32, u32),
    /// The output's scale, and the viewport that shows scale × size pixels at `size`.
    scale: f64,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    configured: bool,
}

impl Drop for Canvas {
    fn drop(&mut self) {
        if let Some(f) = self.fractional.take() {
            f.destroy();
        }
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
    }
}

impl Canvas {
    /// The scale the surface draws at: its output's where the viewport can show it, else 1.
    fn draw_scale(&self) -> f64 {
        if self.viewport.is_some() {
            self.scale
        } else {
            1.0
        }
    }

    /// The buffer's size: the logical size at the scale, rounded up.
    fn physical(&self) -> (u32, u32) {
        let s = self.draw_scale();
        (
            (f64::from(self.size.0) * s).ceil() as u32,
            (f64::from(self.size.1) * s).ceil() as u32,
        )
    }

    /// Tell Slint the size and scale it draws at.
    fn resize_slint(&mut self) {
        let (w, h) = self.physical();
        self.window
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: self.draw_scale() as f32,
            });
        self.window.set_size(PhysicalSize::new(w, h));
        self.window.request_redraw();
    }

    /// Draw a frame if Slint has something new, and commit it.
    fn draw(&mut self) {
        let (w, h) = self.physical();
        if !self.configured || w == 0 || h == 0 {
            return;
        }
        // A fresh frame each time: a menu's surface is transparent where the menu is not.
        self.pixels.clear();
        self.pixels
            .resize(w as usize * h as usize, PremultipliedRgbaColor::default());
        let pixels = &mut self.pixels;
        let drawn = self.window.draw_if_needed(|renderer| {
            let _ = renderer.render(pixels.as_mut_slice(), w as usize);
        });
        if !drawn {
            return;
        }
        let (Ok(wi), Ok(hi)) = (i32::try_from(w), i32::try_from(h)) else {
            return;
        };
        let (buffer, canvas) =
            match self
                .pool
                .create_buffer(wi, hi, wi * 4, wl_shm::Format::Argb8888)
            {
                Ok(b) => b,
                Err(e) => {
                    warn!(%e, "no buffer for a frame");
                    return;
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
        let surface = self.layer.wl_surface();
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(self.size.0 as i32, self.size.1 as i32);
        }
        surface.damage_buffer(0, 0, wi, hi);
        if let Err(e) = buffer.attach_to(surface) {
            warn!(?e, "attaching a frame");
            return;
        }
        self.layer.commit();
    }

    fn dispatch_to_slint(&self, event: WindowEvent) {
        if let Err(e) = self.window.window().dispatch_event_with_result(event) {
            warn!(%e, "input");
        }
    }
}

/// The panel on one output.
struct OutputPanel {
    output: wl_output::WlOutput,
    canvas: Canvas,
    panel: PanelHandle,
}

/// A window-list menu (WLIST-003, WLIST-005): an overlay surface covering its panel's output,
/// with the menu drawn by the button it is for. A click outside the menu or Esc closes it
/// (PANEL-008); it takes the keyboard while open.
struct OverlayMenu {
    canvas: Canvas,
    menu: MenuView,
    /// The panel it is for, and the button's place in that panel.
    panel: u32,
    anchor: (f32, f32, f32, f32),
    /// Set by the menu's callbacks; the loop then drops the menu.
    done: Rc<Cell<bool>>,
}

/// The namespace of the menu overlay surfaces.
pub const MENU_NAMESPACE: &str = "stormdesk-menu";

/// The shell's Wayland client: one panel per output, and the open menu.
struct Panels {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    compositor: CompositorState,
    layer_shell: LayerShell,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    made: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    opts: PanelOptions,
    settings: ShellSettings,
    shared: Rc<Shared>,
    panels: Vec<OutputPanel>,
    menu: Option<OverlayMenu>,
    next_id: u32,
    /// The compositor closed a panel whose output is still there: the shell is done.
    closed: bool,
    error: Option<LayerError>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    keymap: Option<Keyboard>,
    /// The surface with keyboard focus, a panel's or the menu's (PANEL-009).
    key_focus: Option<wl_surface::WlSurface>,
}

impl Panels {
    /// A new layer surface for a Slint window, with a fractional scale and viewport when the
    /// compositor has them. It is committed by the caller once placed.
    fn canvas(
        &mut self,
        qh: &QueueHandle<Self>,
        window: Rc<MinimalSoftwareWindow>,
        layer: Layer,
        namespace: &str,
        output: &wl_output::WlOutput,
        pool_bytes: usize,
    ) -> Option<Canvas> {
        let pool = match SlotPool::new(pool_bytes, &self.shm) {
            Ok(p) => p,
            Err(e) => {
                warn!(%e, "no buffer pool for a surface");
                return None;
            }
        };
        let layer = self.layer_shell.create_layer_surface(
            qh,
            self.compositor.create_surface(qh),
            layer,
            Some(namespace),
            Some(output),
        );
        let id = self.next_id;
        self.next_id += 1;
        let (fractional, viewport) = match (&self.fractional_manager, &self.viewporter) {
            (Some(m), Some(v)) => (
                Some(m.get_fractional_scale(layer.wl_surface(), qh, id)),
                Some(v.get_viewport(layer.wl_surface(), qh, ())),
            ),
            _ => (None, None),
        };
        Some(Canvas {
            id,
            layer,
            window,
            pool,
            pixels: Vec::new(),
            size: (0, 0),
            scale: 1.0,
            viewport,
            fractional,
            configured: false,
        })
    }

    /// Make the panel for `output` (PANEL-010): its own Slint panel on its own layer surface,
    /// on that output.
    fn add(&mut self, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.panels.iter().any(|p| p.output == output) {
            return;
        }
        let id = self.next_id;
        let opts = PanelOptions {
            settings: self.settings.clone(),
            ..self.opts
        };
        let panel = match panel::build(opts, self.shared.clone(), id) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e.into());
                return;
            }
        };
        if let Err(e) = panel.show() {
            self.error = Some(e.into());
            return;
        }
        // Slint makes the window adapter when the panel first touches its window.
        let _ = panel.window();
        let Some(window) = self.made.borrow_mut().take() else {
            warn!("the panel made no window");
            return;
        };
        let bytes = 1920 * self.settings.panel_height as usize * 4;
        let Some(canvas) = self.canvas(qh, window, Layer::Top, PANEL_NAMESPACE, &output, bytes)
        else {
            return;
        };
        // PANEL-001: bottom edge, full width, panel height, exclusive zone of the same height;
        // or the edge and height from the settings. The keyboard only when the compositor
        // gives it (PANEL-009: Super+Alt+P).
        place(&canvas.layer, &self.settings);
        canvas
            .layer
            .set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        // The first commit carries no buffer; the compositor answers with the size to draw at.
        canvas.layer.commit();
        debug!(id = canvas.id, output = ?output.id(), "panel added");
        self.panels.push(OutputPanel {
            output,
            canvas,
            panel,
        });
    }

    /// Drop the panel for `output`: the output went (PANEL-010).
    fn remove(&mut self, output: &wl_output::WlOutput) {
        let before = self.panels.len();
        self.panels.retain(|p| &p.output != output);
        if self.panels.len() != before {
            debug!(output = ?output.id(), "panel removed");
        }
        if self
            .menu
            .as_ref()
            .is_some_and(|m| !self.panels.iter().any(|p| p.canvas.id == m.panel))
        {
            self.close_menu();
            self.shared.dismiss();
        }
    }

    /// The canvas showing `surface`: a panel's or the menu's.
    fn canvas_for(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut Canvas> {
        if let Some(m) = &mut self.menu
            && m.canvas.layer.wl_surface() == surface
        {
            return Some(&mut m.canvas);
        }
        self.panels
            .iter_mut()
            .find(|p| p.canvas.layer.wl_surface() == surface)
            .map(|p| &mut p.canvas)
    }

    /// Apply new settings to every panel: the panel's own, and the surface's edge and height,
    /// which the compositor answers with a configure for the new size.
    fn apply_settings(&mut self, settings: ShellSettings) {
        let moved = (settings.edge, settings.panel_height)
            != (self.settings.edge, self.settings.panel_height);
        for p in &mut self.panels {
            p.panel.apply(&settings);
            if moved {
                place(&p.canvas.layer, &settings);
                p.canvas.layer.commit();
            }
            p.canvas.window.request_redraw();
        }
        self.settings = settings;
        if moved && self.menu.is_some() {
            self.close_menu();
            self.shared.dismiss();
        }
    }

    /// Show the menu a panel asked for, in place of any open one.
    fn open_menu(&mut self, qh: &QueueHandle<Self>, req: MenuRequest) {
        self.close_menu();
        let Some(output) = self
            .panels
            .iter()
            .find(|p| p.canvas.id == req.panel)
            .map(|p| p.output.clone())
        else {
            self.shared.dismiss();
            return;
        };
        let done = Rc::new(Cell::new(false));
        let d = done.clone();
        let edge = edge_name(self.settings.edge);
        let menu = MenuView::new(
            &self.shared,
            &req,
            self.settings.dark,
            Some(edge),
            move || {
                d.set(true);
            },
        );
        let menu = match menu {
            Ok(m) => m,
            Err(e) => {
                warn!(%e, "no menu");
                self.shared.dismiss();
                return;
            }
        };
        if let Err(e) = menu.show() {
            warn!(%e, "showing the menu");
            self.shared.dismiss();
            return;
        }
        let _ = menu.window();
        let Some(window) = self.made.borrow_mut().take() else {
            warn!("the menu made no window");
            self.shared.dismiss();
            return;
        };
        let Some(canvas) = self.canvas(
            qh,
            window,
            Layer::Overlay,
            MENU_NAMESPACE,
            &output,
            1920 * 1080 * 4,
        ) else {
            self.shared.dismiss();
            return;
        };
        // All of the output, over the panel too, and all of the keyboard while open.
        canvas
            .layer
            .set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        canvas.layer.set_size(0, 0);
        canvas.layer.set_exclusive_zone(-1);
        canvas
            .layer
            .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        canvas.layer.commit();
        debug!(entries = req.entries.len(), "menu opened");
        self.menu = Some(OverlayMenu {
            canvas,
            menu,
            panel: req.panel,
            anchor: req.anchor,
            done,
        });
    }

    fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            let _ = m.menu.hide();
            if self.key_focus.as_ref() == Some(m.canvas.layer.wl_surface()) {
                self.key_focus = None;
            }
            debug!("menu closed");
        }
    }

    /// Place the open menu's button in the menu surface's coordinates, which cover the output.
    fn place_menu(&mut self) {
        let Some(m) = &mut self.menu else {
            return;
        };
        let Some(panel) = self.panels.iter().find(|p| p.canvas.id == m.panel) else {
            return;
        };
        let (ow, oh) = (m.canvas.size.0 as f32, m.canvas.size.1 as f32);
        let (pw, ph) = (panel.canvas.size.0 as f32, panel.canvas.size.1 as f32);
        let (px, py) = match self.settings.edge {
            Edge::Bottom => (0.0, oh - ph),
            Edge::Right => (ow - pw, 0.0),
            Edge::Top | Edge::Left => (0.0, 0.0),
        };
        let (x, y, w, h) = m.anchor;
        m.menu.set_anchor((px + x, py + y, w, h));
    }

    /// PANEL-009: panel `id` gave the keyboard back: let go of it, so the compositor returns it
    /// to the window that had it, then take it on demand again.
    fn release_keyboard(&mut self, id: u32) {
        let Some(p) = self.panels.iter().find(|p| p.canvas.id == id) else {
            return;
        };
        p.panel.set_keyboard(false);
        let layer = &p.canvas.layer;
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        layer.commit();
    }

    /// The keyboard moved to `surface`, or away (`None`).
    fn keyboard_to(&mut self, surface: Option<wl_surface::WlSurface>) {
        if let Some(old) = self.key_focus.take()
            && let Some(c) = self.canvas_for(&old)
        {
            c.dispatch_to_slint(WindowEvent::WindowActiveChanged(false));
        }
        for p in &self.panels {
            let has = surface.as_ref() == Some(p.canvas.layer.wl_surface());
            p.panel.set_keyboard(has);
        }
        if let Some(s) = &surface
            && let Some(c) = self.canvas_for(s)
        {
            c.dispatch_to_slint(WindowEvent::WindowActiveChanged(true));
        }
        self.key_focus = surface;
    }

    /// A key went down or up on the surface with the keyboard.
    fn key(&mut self, code: u32, pressed: bool) {
        let Some(text) = self.keymap.as_ref().and_then(|k| k.text(code)) else {
            return;
        };
        let Some(surface) = self.key_focus.clone() else {
            return;
        };
        if let Some(c) = self.canvas_for(&surface) {
            c.dispatch_to_slint(if pressed {
                WindowEvent::KeyPressed { text }
            } else {
                WindowEvent::KeyReleased { text }
            });
        }
    }

    /// Show the menus the panels asked for, let go of the keyboard a panel gave back, and drop
    /// a menu that is done.
    fn serve_panels(&mut self, qh: &QueueHandle<Self>) {
        self.shared.poll_apps();
        if self.menu.as_ref().is_some_and(|m| m.done.get()) {
            self.close_menu();
        }
        if self.shared.take_menu_wanted() {
            if self.menu.is_some() {
                self.close_menu();
                self.shared.dismiss();
            } else if let Some(p) = self.panels.first() {
                p.panel.component().invoke_menu_clicked();
            }
        }
        if let Some(req) = self.shared.take_menu() {
            self.open_menu(qh, req);
        }
        if let Some(id) = self.shared.take_released() {
            self.release_keyboard(id);
        }
    }

    fn draw(&mut self) {
        for p in &mut self.panels {
            p.canvas.draw();
        }
        if let Some(m) = &mut self.menu {
            m.canvas.draw();
        }
    }
}

/// The panel's edge as the menu component names it.
fn edge_name(edge: Edge) -> &'static str {
    match edge {
        Edge::Bottom => "bottom",
        Edge::Top => "top",
        Edge::Left => "left",
        Edge::Right => "right",
    }
}

/// Run the panels on `conn` as layer surfaces, one per output, until `stop` is set or the
/// compositor closes a panel whose output is still there. Settings sent on `settings` apply as
/// they arrive. The window list acts on its own windows only.
///
/// Installs a Slint platform on this thread (see the module docs).
pub fn run(
    conn: Connection,
    opts: PanelOptions,
    settings: Option<SettingsReceiver>,
    stop: Option<Arc<AtomicBool>>,
) -> Result<(), LayerError> {
    run_wired(conn, opts, Wiring::default(), settings, None, stop)
}

/// Sends the compositor's messages to running panels (see [`compositor_channel`]).
pub type CompositorSender = channel::Sender<CompositorToShell>;
/// The panels' end of [`compositor_channel`], handed to [`run_wired`].
pub type CompositorReceiver = channel::Channel<CompositorToShell>;

/// A channel for the compositor's messages (the window list's feed); the sender can live on the
/// thread that reads the compositor link.
pub fn compositor_channel() -> (CompositorSender, CompositorReceiver) {
    channel::channel()
}

/// [`run`], with the window list wired to the compositor and the desktop entries (`wiring`), and
/// the compositor's messages arriving on `from_compositor`.
pub fn run_wired(
    conn: Connection,
    opts: PanelOptions,
    wiring: Wiring,
    settings: Option<SettingsReceiver>,
    from_compositor: Option<CompositorReceiver>,
    stop: Option<Arc<AtomicBool>>,
) -> Result<(), LayerError> {
    let (globals, queue) = registry_queue_init::<Panels>(&conn).map_err(wl)?;
    let qh = queue.handle();
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|_| LayerError::NoLayerShell)?;
    let compositor = CompositorState::bind(&globals, &qh).map_err(wl)?;
    let shm = Shm::bind(&globals, &qh).map_err(wl)?;
    // Fractional scales need both; without them the panels draw at 1.
    let fractional_manager: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();

    let made = Rc::new(RefCell::new(None));
    slint::platform::set_platform(Box::new(LayerPlatform {
        made: made.clone(),
        start: Instant::now(),
    }))
    .map_err(|_| LayerError::PlatformAlreadySet)?;

    // Panels are made as the outputs announce themselves (`OutputHandler::new_output`).
    let mut panels = Panels {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm,
        compositor,
        layer_shell,
        fractional_manager,
        viewporter,
        made,
        opts: opts.clone(),
        settings: opts.settings.clone(),
        shared: Shared::new(opts, wiring),
        panels: Vec::new(),
        menu: None,
        next_id: 1,
        closed: false,
        error: None,
        pointer: None,
        keyboard: None,
        keymap: None,
        key_focus: None,
    };

    let mut event_loop: EventLoop<Panels> = EventLoop::try_new().map_err(wl)?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| wl(e.error))?;
    if let Some(settings) = settings {
        event_loop
            .handle()
            .insert_source(settings, |event, _, panels| {
                if let channel::Event::Msg(s) = event {
                    panels.apply_settings(s);
                }
            })
            .map_err(|e| wl(e.error))?;
    }
    if let Some(rx) = from_compositor {
        event_loop
            .handle()
            .insert_source(rx, |event, _, panels| {
                if let channel::Event::Msg(m) = event {
                    panels.shared.apply(m);
                }
            })
            .map_err(|e| wl(e.error))?;
    }

    while !panels.closed && !stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) {
        if let Some(e) = panels.error.take() {
            return Err(e);
        }
        slint::platform::update_timers_and_animations();
        panels.serve_panels(&qh);
        // Nothing more is drawn while the compositor has yet to read what there is.
        if stormdesk_platform::send(&conn).map_err(wl)? {
            panels.draw();
            stormdesk_platform::send(&conn).map_err(wl)?;
        }
        let wait = slint::platform::duration_until_next_timer_update()
            .unwrap_or(Duration::from_secs(1))
            .min(Duration::from_millis(100));
        event_loop.dispatch(Some(wait), &mut panels).map_err(wl)?;
    }
    debug!("panel layer surfaces done");
    Ok(())
}

impl CompositorHandler for Panels {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
        // The panels follow fractional-scale-v1 (`PreferredScale`), which carries fractional
        // and integer scales alike.
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for Panels {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.add(qh, output);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.remove(&output);
    }
}

impl LayerShellHandler for Panels {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self
            .menu
            .as_ref()
            .is_some_and(|m| m.canvas.layer.wl_surface() == layer.wl_surface())
        {
            self.close_menu();
            self.shared.dismiss();
            return;
        }
        let Some(i) = self
            .panels
            .iter()
            .position(|p| p.canvas.layer.wl_surface() == layer.wl_surface())
        else {
            return;
        };
        let p = self.panels.remove(i);
        // When an output goes, its global goes and its panel is dropped with it. A panel closed
        // on an output that is still there means the compositor wants it gone; once none is
        // left the shell is done.
        if self.output_state.outputs().any(|o| o == p.output) {
            debug!(id = p.canvas.id, "the compositor closed a panel");
            self.closed = self.panels.is_empty();
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let settings = self.settings.clone();
        if let Some(m) = &mut self.menu
            && m.canvas.layer.wl_surface() == layer.wl_surface()
        {
            let (w, h) = configure.new_size;
            if w > 0 && h > 0 && ((w, h) != m.canvas.size || !m.canvas.configured) {
                m.canvas.size = (w, h);
                m.canvas.configured = true;
                m.canvas.resize_slint();
            }
            self.place_menu();
            return;
        }
        let Some(p) = self
            .panels
            .iter_mut()
            .find(|p| p.canvas.layer.wl_surface() == layer.wl_surface())
        else {
            return;
        };
        let p = &mut p.canvas;
        // Along the edge the compositor picks the length (0 means it has not yet); across it the
        // panel's height applies if the compositor leaves it to us.
        let across = settings.panel_height;
        let (w, h) = match configure.new_size {
            (0, h) if settings.edge.is_vertical() => (across, h),
            (w, 0) if !settings.edge.is_vertical() => (w, across),
            size => size,
        };
        if w == 0 || h == 0 {
            return;
        }
        if (w, h) != p.size || !p.configured {
            p.size = (w, h);
            p.configured = true;
            p.resize_slint();
        }
    }
}

impl SeatHandler for Panels {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(p) => self.pointer = Some(p),
                Err(e) => warn!(%e, "no pointer for the panel"),
            }
        }
        // PANEL-009: keys, read with the compositor's keymap.
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
        if capability == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
            self.keyboard_to(None);
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for Panels {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            if let Some(c) = self.canvas_for(&e.surface) {
                c.dispatch_to_slint(slint_event(e.position, &e.kind));
            }
        }
    }
}

impl ShmHandler for Panels {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Panels {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpFractionalScaleV1, u32> for Panels {
    fn event(
        panels: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let canvas = panels
            .panels
            .iter_mut()
            .map(|p| &mut p.canvas)
            .chain(panels.menu.as_mut().map(|m| &mut m.canvas))
            .find(|c| c.id == *id);
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(p) = canvas
        {
            let scale = f64::from(scale) / 120.0;
            if scale != p.scale {
                debug!(id, scale, "panel scale");
                p.scale = scale;
                if p.configured {
                    p.resize_slint();
                }
            }
            let scales = panels.panels.iter().map(|p| p.canvas.scale);
            panels.shared.set_icon_scale(scales.fold(1.0, f64::max));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Panels {
    fn event(
        panels: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    warn!(?format, "a keymap format other than XKB");
                    return;
                }
                match Keyboard::from_file(&fd.into(), size) {
                    Ok(k) => panels.keymap = Some(k),
                    Err(e) => warn!(%e, "the compositor's keymap"),
                }
            }
            wl_keyboard::Event::Enter { surface, .. } => panels.keyboard_to(Some(surface)),
            wl_keyboard::Event::Leave { .. } => panels.keyboard_to(None),
            wl_keyboard::Event::Key { key, state, .. } => match state {
                WEnum::Value(wl_keyboard::KeyState::Pressed) => panels.key(key, true),
                WEnum::Value(wl_keyboard::KeyState::Released) => panels.key(key, false),
                _ => {}
            },
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(k) = &mut panels.keymap {
                    k.set_modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(Panels: WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(Panels: WpViewporter);
wayland_client::delegate_noop!(Panels: WpViewport);

delegate_compositor!(Panels);
delegate_output!(Panels);
delegate_shm!(Panels);
delegate_seat!(Panels);
delegate_pointer!(Panels);
delegate_layer!(Panels);
delegate_registry!(Panels);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_buttons() {
        assert_eq!(slint_button(0x110), PointerEventButton::Left);
        assert_eq!(slint_button(0x111), PointerEventButton::Right);
        assert_eq!(slint_button(0x112), PointerEventButton::Middle);
        assert_eq!(slint_button(0x113), PointerEventButton::Other);
    }

    #[test]
    fn press_and_release_keep_position_and_button() {
        let press = PointerEventKind::Press {
            time: 0,
            button: 0x110,
            serial: 1,
        };
        assert_eq!(
            slint_event((12.0, 20.0), &press),
            WindowEvent::PointerPressed {
                position: LogicalPosition::new(12.0, 20.0),
                button: PointerEventButton::Left,
            }
        );
        let leave = PointerEventKind::Leave { serial: 2 };
        assert_eq!(slint_event((0.0, 0.0), &leave), WindowEvent::PointerExited);
    }
}
