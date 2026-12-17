//! The panel as a wlr-layer-shell surface (PANEL-001; spike #3).
//!
//! Slint has no layer-shell backend, so the shell brings its own Slint platform: Slint's software
//! renderer draws the panel into a [`MinimalSoftwareWindow`], and this module puts each frame in a
//! wl_shm buffer on a layer surface anchored to the bottom edge, 40 logical px tall, with an
//! exclusive zone of the same height (PANEL-001), or to the edge and height the settings give
//! (#56), which can change while it runs. Pointer input from the compositor goes back to Slint as
//! window events.
//!
//! It draws at its output's scale, fractional ones included (fractional-scale-v1 with a
//! viewport; #7): scale × logical pixels, shown at its logical size, so it stays sharp on
//! high-DPI monitors.
//!
//! Slint's platform is per thread: [`run`] installs this module's platform on the calling thread,
//! so it must run on a thread that has not used Slint yet.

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
use tracing::{debug, warn};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::panel::{self, PanelHandle, PanelOptions};
use crate::settings::{Edge, ShellSettings};

/// The layer-shell namespace of the panel surface.
pub const NAMESPACE: &str = "stormdesk-panel";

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

/// Slint platform whose one window is the layer surface's.
struct LayerPlatform {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}

impl Platform for LayerPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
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

struct PanelSurface {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    window: Rc<MinimalSoftwareWindow>,
    panel: PanelHandle,
    settings: ShellSettings,
    pixels: Vec<PremultipliedRgbaColor>,
    /// The size the compositor configured, in logical pixels.
    size: (u32, u32),
    /// The output's scale, and the viewport that shows scale × size pixels at `size`.
    scale: f64,
    viewport: Option<WpViewport>,
    _fractional: Option<WpFractionalScaleV1>,
    configured: bool,
    closed: bool,
    pointer: Option<wl_pointer::WlPointer>,
}

impl PanelSurface {
    /// The buffer's size: the logical size at the scale, rounded up.
    fn physical(&self) -> (u32, u32) {
        let s = if self.viewport.is_some() {
            self.scale
        } else {
            1.0
        };
        (
            (f64::from(self.size.0) * s).ceil() as u32,
            (f64::from(self.size.1) * s).ceil() as u32,
        )
    }

    /// Tell Slint the size and scale it draws at.
    fn resize_slint(&mut self) {
        let (w, h) = self.physical();
        let s = if self.viewport.is_some() {
            self.scale
        } else {
            1.0
        };
        self.window
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: s as f32,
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
                    warn!(%e, "no buffer for the panel frame");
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
            warn!(?e, "attaching the panel frame");
            return;
        }
        self.layer.commit();
    }

    /// Apply new settings: the panel's own, and the surface's edge and height, which the
    /// compositor answers with a configure for the new size.
    fn apply_settings(&mut self, settings: ShellSettings) {
        self.panel.apply(&settings);
        if (settings.edge, settings.panel_height)
            != (self.settings.edge, self.settings.panel_height)
        {
            place(&self.layer, &settings);
            self.layer.commit();
        }
        self.settings = settings;
        self.window.request_redraw();
    }

    fn dispatch_to_slint(&self, event: WindowEvent) {
        if let Err(e) = self.window.window().dispatch_event_with_result(event) {
            warn!(%e, "panel input");
        }
    }
}

/// Run the panel on `conn` as a layer surface until the compositor closes it or `stop` is set.
/// Settings sent on `settings` apply as they arrive.
///
/// Installs a Slint platform on this thread (see the module docs).
pub fn run(
    conn: Connection,
    opts: PanelOptions,
    settings: Option<SettingsReceiver>,
    stop: Option<Arc<AtomicBool>>,
) -> Result<(), LayerError> {
    let (globals, queue) = registry_queue_init::<PanelSurface>(&conn).map_err(wl)?;
    let qh = queue.handle();
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|_| LayerError::NoLayerShell)?;
    let compositor = CompositorState::bind(&globals, &qh).map_err(wl)?;
    let shm = Shm::bind(&globals, &qh).map_err(wl)?;
    // Fractional scales need both; without them the panel draws at 1.
    let fractional_manager: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LayerPlatform {
        window: window.clone(),
        start: Instant::now(),
    }))
    .map_err(|_| LayerError::PlatformAlreadySet)?;
    let panel = panel::build(opts)?;
    panel.show()?;

    // PANEL-001: bottom edge, full width, panel height, exclusive zone of the same height; or
    // the edge and height from the settings.
    let layer = layer_shell.create_layer_surface(
        &qh,
        compositor.create_surface(&qh),
        Layer::Top,
        Some(NAMESPACE),
        None,
    );
    place(&layer, &opts.settings);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    let (fractional, viewport) = match (&fractional_manager, &viewporter) {
        (Some(m), Some(v)) => (
            Some(m.get_fractional_scale(layer.wl_surface(), &qh, ())),
            Some(v.get_viewport(layer.wl_surface(), &qh, ())),
        ),
        _ => (None, None),
    };
    // The first commit carries no buffer; the compositor answers with the size to draw at.
    layer.commit();

    let mut surface = PanelSurface {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        pool: SlotPool::new(1920 * opts.settings.panel_height as usize * 4, &shm).map_err(wl)?,
        shm,
        layer,
        window,
        panel,
        settings: opts.settings,
        pixels: Vec::new(),
        size: (0, 0),
        scale: 1.0,
        viewport,
        _fractional: fractional,
        configured: false,
        closed: false,
        pointer: None,
    };

    let mut event_loop: EventLoop<PanelSurface> = EventLoop::try_new().map_err(wl)?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| wl(e.error))?;
    if let Some(settings) = settings {
        event_loop
            .handle()
            .insert_source(settings, |event, _, surface| {
                if let channel::Event::Msg(s) = event {
                    surface.apply_settings(s);
                }
            })
            .map_err(|e| wl(e.error))?;
    }

    while !surface.closed && !stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) {
        slint::platform::update_timers_and_animations();
        surface.draw();
        conn.flush().map_err(wl)?;
        let wait = slint::platform::duration_until_next_timer_update()
            .unwrap_or(Duration::from_secs(1))
            .min(Duration::from_millis(100));
        event_loop.dispatch(Some(wait), &mut surface).map_err(wl)?;
    }
    debug!("panel layer surface done");
    Ok(())
}

impl CompositorHandler for PanelSurface {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
        // The panel follows fractional-scale-v1 (`PreferredScale`), which carries fractional and
        // integer scales alike.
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

impl OutputHandler for PanelSurface {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for PanelSurface {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        // Along the edge the compositor picks the length (0 means it has not yet); across it the
        // panel's height applies if the compositor leaves it to us.
        let across = self.settings.panel_height;
        let (w, h) = match configure.new_size {
            (0, h) if self.settings.edge.is_vertical() => (across, h),
            (w, 0) if !self.settings.edge.is_vertical() => (w, across),
            size => size,
        };
        if w == 0 || h == 0 {
            return;
        }
        if (w, h) != self.size || !self.configured {
            self.size = (w, h);
            self.configured = true;
            self.resize_slint();
        }
    }
}

impl SeatHandler for PanelSurface {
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
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for PanelSurface {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            if &e.surface != self.layer.wl_surface() {
                continue;
            }
            self.dispatch_to_slint(slint_event(e.position, &e.kind));
        }
    }
}

impl ShmHandler for PanelSurface {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for PanelSurface {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpFractionalScaleV1, ()> for PanelSurface {
    fn event(
        panel: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            let scale = f64::from(scale) / 120.0;
            if scale != panel.scale {
                debug!(scale, "panel scale");
                panel.scale = scale;
                if panel.configured {
                    panel.resize_slint();
                }
            }
        }
    }
}

wayland_client::delegate_noop!(PanelSurface: WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(PanelSurface: WpViewporter);
wayland_client::delegate_noop!(PanelSurface: WpViewport);

delegate_compositor!(PanelSurface);
delegate_output!(PanelSurface);
delegate_shm!(PanelSurface);
delegate_seat!(PanelSurface);
delegate_pointer!(PanelSurface);
delegate_layer!(PanelSurface);
delegate_registry!(PanelSurface);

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
