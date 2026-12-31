//! Nested backend (COMP-001, ADR-0010): the compositor runs as a client of another Wayland
//! compositor, the host, with each of its outputs shown in a host window.
//!
//! Each frame is the output as [`State::screenshot_output`] composites it, copied into a wl_shm
//! buffer: no GPU and no C libraries. The host's pointer, wheel and keyboard on a window are the
//! compositor's input on that output; the host window's size is the output's mode. The windows'
//! frame callbacks are what pace the compositor's clients ([`State::send_frames`]).
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::io::ErrorKind;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_output, delegate_registry, delegate_seat, delegate_shm,
    delegate_xdg_shell, delegate_xdg_window, registry_handlers,
};
use tracing::{debug, warn};
use wayland_client::backend::WaylandError;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};

use crate::headless::{Headless, HeadlessError};
use crate::state::PointerCursor;

/// How often the outputs are drawn and clients told of a frame, at most: 60 Hz.
pub const FRAME: Duration = Duration::from_millis(16);

/// The host windows' app-id.
pub const APP_ID: &str = "stormdesk-nested";

/// Errors setting up or running the nested backend.
#[derive(Debug, thiserror::Error)]
pub enum NestedError {
    #[error("the host compositor: {0}")]
    Host(String),
    #[error(transparent)]
    Compositor(#[from] HeadlessError),
}

fn host_error<E: std::fmt::Display>(e: E) -> NestedError {
    NestedError::Host(e.to_string())
}

/// What the host told the compositor, applied to it after each read.
#[derive(Debug, Clone, PartialEq)]
enum Input {
    /// The pointer is at a point of an output, in its logical pixels.
    Motion {
        output: String,
        at: (f64, f64),
        time: u32,
    },
    Button {
        button: u32,
        pressed: bool,
        time: u32,
    },
    Axis {
        horizontal: bool,
        value: f64,
        v120: Option<i32>,
        time: u32,
    },
    Key {
        code: u32,
        pressed: bool,
        time: u32,
    },
}

/// One output's window on the host.
struct OutputWindow {
    output: String,
    window: Window,
    /// The size the output is drawn at, in the window's pixels.
    size: (i32, i32),
    configured: bool,
    /// A frame is on its way to the host: the next waits for its callback.
    in_flight: bool,
    /// What was last shown, so an unchanged output is not sent again.
    shown: Option<Vec<u8>>,
}

/// The host side: the protocol objects and what arrived.
struct Host {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    shm: Shm,
    windows: Vec<OutputWindow>,
    input: Vec<Input>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    cursor_shapes: Option<WpCursorShapeManagerV1>,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    /// The output under the host's pointer and the serial of its entering, for setting the cursor.
    pointer_on: Option<(String, u32)>,
    /// A wheel's turns since the last pointer frame: (horizontal, value, v120).
    axis: Vec<(bool, f64, Option<i32>)>,
    axis_time: u32,
    /// Keys pressed through the host, released when its keyboard leaves.
    keys_down: Vec<u32>,
    closed: bool,
}

impl Host {
    fn window_of(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut OutputWindow> {
        self.windows
            .iter_mut()
            .find(|w| w.window.wl_surface() == surface)
    }

    fn flush_axis(&mut self) {
        let time = self.axis_time;
        for (horizontal, value, v120) in std::mem::take(&mut self.axis) {
            self.input.push(Input::Axis {
                horizontal,
                value,
                v120,
                time,
            });
        }
    }
}

/// The compositor on the nested backend.
pub struct Nested {
    comp: Headless,
    conn: Connection,
    queue: EventQueue<Host>,
    host: Host,
    pool: SlotPool,
    start: Instant,
    next_frame: Instant,
    /// The cursor last set on the host, so it is set again only when it changes.
    cursor: Option<(PointerCursor, u32)>,
}

impl std::fmt::Debug for Nested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nested")
            .field("comp", &self.comp)
            .finish_non_exhaustive()
    }
}

impl Nested {
    /// Show `comp`'s outputs on the host at the other end of `conn`, one window each.
    pub fn new(mut comp: Headless, conn: Connection) -> Result<Self, NestedError> {
        let (globals, queue) = registry_queue_init::<Host>(&conn).map_err(host_error)?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).map_err(host_error)?;
        let xdg = XdgShell::bind(&globals, &qh).map_err(host_error)?;
        let shm = Shm::bind(&globals, &qh).map_err(host_error)?;
        let cursor_shapes = globals
            .bind::<WpCursorShapeManagerV1, _, _>(&qh, 1..=1, ())
            .ok();
        let mut windows = Vec::new();
        let mut bytes = 0;
        for o in comp.state().outputs() {
            let surface = compositor.create_surface(&qh);
            let window = xdg.create_window(surface, WindowDecorations::RequestServer, &qh);
            window.set_title(format!("stormdesk {}", o.name));
            window.set_app_id(APP_ID);
            window.commit();
            let size = (o.geometry.w, o.geometry.h);
            bytes += usize::try_from(size.0 * size.1 * 4).unwrap_or(0);
            windows.push(OutputWindow {
                output: o.name,
                window,
                size,
                configured: false,
                in_flight: false,
                shown: None,
            });
        }
        let pool = SlotPool::new(bytes.max(4096), &shm).map_err(host_error)?;
        let host = Host {
            registry: RegistryState::new(&globals),
            seats: SeatState::new(&globals, &qh),
            outputs: OutputState::new(&globals, &qh),
            shm,
            windows,
            input: Vec::new(),
            pointer: None,
            keyboard: None,
            cursor_shapes,
            cursor_device: None,
            pointer_on: None,
            axis: Vec::new(),
            axis_time: 0,
            keys_down: Vec::new(),
            closed: false,
        };
        conn.flush().map_err(host_error)?;
        let fd = conn
            .backend()
            .poll_fd()
            .try_clone_to_owned()
            .map_err(host_error)?;
        comp.wake_on(fd)?;
        let now = Instant::now();
        Ok(Self {
            comp,
            conn,
            queue,
            host,
            pool,
            start: now,
            next_frame: now,
            cursor: None,
        })
    }

    /// The compositor.
    pub fn compositor(&self) -> &Headless {
        &self.comp
    }

    /// The compositor, to change.
    pub fn compositor_mut(&mut self) -> &mut Headless {
        &mut self.comp
    }

    /// Handle what clients and the host sent, waiting up to `timeout`, and show a frame when one
    /// is due. `false` once the host closed the windows.
    pub fn dispatch(&mut self, timeout: Duration) -> Result<bool, NestedError> {
        let wait = timeout.min(self.next_frame.saturating_duration_since(Instant::now()));
        self.comp.dispatch(wait)?;
        self.read_host()?;
        self.apply_input();
        if Instant::now() >= self.next_frame {
            self.next_frame = Instant::now() + FRAME;
            self.frame();
        }
        self.update_cursor();
        self.comp.flush()?;
        match self.conn.flush() {
            // The host is busy. What is left goes the next time.
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
            sent => sent.map_err(host_error)?,
        }
        Ok(!self.host.closed)
    }

    /// Run until the host closes the windows or the user has logged out (SESS-004).
    pub fn run(&mut self) -> Result<(), NestedError> {
        while !self.comp.state_mut().logged_out() && self.dispatch(FRAME)? {}
        Ok(())
    }

    fn read_host(&mut self) -> Result<(), NestedError> {
        self.queue
            .dispatch_pending(&mut self.host)
            .map_err(host_error)?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(host_error(e)),
            }
        }
        self.queue
            .dispatch_pending(&mut self.host)
            .map_err(host_error)?;
        Ok(())
    }

    fn apply_input(&mut self) {
        let outputs = self.comp.state().outputs();
        let state = self.comp.state_mut();
        for input in std::mem::take(&mut self.host.input) {
            match input {
                Input::Motion { output, at, time } => {
                    if let Some(o) = outputs.iter().find(|o| o.name == output) {
                        let p = (
                            f64::from(o.geometry.x) + at.0,
                            f64::from(o.geometry.y) + at.1,
                        );
                        state.pointer_motion(p, time);
                    }
                }
                Input::Button {
                    button,
                    pressed,
                    time,
                } => state.pointer_button(button, pressed, time),
                Input::Axis {
                    horizontal,
                    value,
                    v120,
                    time,
                } => state.pointer_axis(horizontal, value, v120, time),
                Input::Key {
                    code,
                    pressed,
                    time,
                } => state.key(code, pressed, time),
            }
        }
    }

    /// Resize outputs to their windows, show what changed and tell clients of the frame.
    fn frame(&mut self) {
        self.resize_outputs();
        let time = self.start.elapsed();
        let qh = self.queue.handle();
        for w in &mut self.host.windows {
            if !w.configured {
                continue;
            }
            let state = self.comp.state_mut();
            state.send_frames(&w.output, time);
            if w.in_flight {
                continue;
            }
            let Some(image) = state.screenshot_output(&w.output) else {
                continue;
            };
            if image.width <= 0 || image.height <= 0 {
                continue;
            }
            if w.shown.as_deref() == Some(image.bytes.as_slice()) {
                continue;
            }
            let (buffer, canvas) = match self.pool.create_buffer(
                image.width,
                image.height,
                image.stride,
                wl_shm::Format::Xrgb8888,
            ) {
                Ok(b) => b,
                Err(e) => {
                    warn!(%e, output = w.output, "no buffer for a frame");
                    continue;
                }
            };
            let n = canvas.len().min(image.bytes.len());
            canvas[..n].copy_from_slice(&image.bytes[..n]);
            let surface = w.window.wl_surface();
            if let Err(e) = buffer.attach_to(surface) {
                warn!(?e, "attaching a frame");
                continue;
            }
            surface.damage_buffer(0, 0, image.width, image.height);
            surface.frame(&qh, surface.clone());
            w.window.commit();
            w.in_flight = true;
            w.shown = Some(image.bytes);
        }
    }

    /// Show on the host the cursor the client under the pointer asked for.
    fn update_cursor(&mut self) {
        let Some((_, serial)) = &self.host.pointer_on else {
            return;
        };
        let want = (self.comp.state().pointer_cursor(), *serial);
        if self.cursor.as_ref() == Some(&want) {
            return;
        }
        let Some(pointer) = &self.host.pointer else {
            return;
        };
        match &want.0 {
            PointerCursor::Hidden => pointer.set_cursor(want.1, None, 0, 0),
            PointerCursor::Named(name) => {
                if let Some(device) = &self.host.cursor_device {
                    device.set_shape(want.1, shape(name));
                }
            }
            // A cursor a client drew itself is shown as the default arrow on the host.
            PointerCursor::Image(_) => {
                if let Some(device) = &self.host.cursor_device {
                    device.set_shape(want.1, Shape::Default);
                }
            }
        }
        self.cursor = Some(want);
    }
}

/// The cursor-shape protocol's shape for a cursor name (the CSS names).
fn shape(name: &str) -> Shape {
    match name {
        "context-menu" => Shape::ContextMenu,
        "help" => Shape::Help,
        "pointer" => Shape::Pointer,
        "progress" => Shape::Progress,
        "wait" => Shape::Wait,
        "cell" => Shape::Cell,
        "crosshair" => Shape::Crosshair,
        "text" => Shape::Text,
        "vertical-text" => Shape::VerticalText,
        "alias" => Shape::Alias,
        "copy" => Shape::Copy,
        "move" => Shape::Move,
        "no-drop" => Shape::NoDrop,
        "not-allowed" => Shape::NotAllowed,
        "grab" => Shape::Grab,
        "grabbing" => Shape::Grabbing,
        "e-resize" => Shape::EResize,
        "n-resize" => Shape::NResize,
        "ne-resize" => Shape::NeResize,
        "nw-resize" => Shape::NwResize,
        "s-resize" => Shape::SResize,
        "se-resize" => Shape::SeResize,
        "sw-resize" => Shape::SwResize,
        "w-resize" => Shape::WResize,
        "ew-resize" => Shape::EwResize,
        "ns-resize" => Shape::NsResize,
        "nesw-resize" => Shape::NeswResize,
        "nwse-resize" => Shape::NwseResize,
        "col-resize" => Shape::ColResize,
        "row-resize" => Shape::RowResize,
        "all-scroll" => Shape::AllScroll,
        "zoom-in" => Shape::ZoomIn,
        "zoom-out" => Shape::ZoomOut,
        _ => Shape::Default,
    }
}

impl Nested {
    /// Follow a host window's new size: its output takes that mode.
    fn resize_outputs(&mut self) {
        let mut changes = Vec::new();
        for w in &self.host.windows {
            changes.push((w.output.clone(), w.size));
        }
        let state = self.comp.state_mut();
        let current: HashMap<String, ((i32, i32), f64)> = state
            .outputs()
            .into_iter()
            .map(|o| (o.name, ((o.geometry.w, o.geometry.h), o.scale)))
            .collect();
        for (name, size) in changes {
            let Some(&(now, scale)) = current.get(&name) else {
                continue;
            };
            if now != size {
                // The window is in the output's logical pixels; its mode is in physical ones.
                let mode = (
                    (f64::from(size.0) * scale).round() as i32,
                    (f64::from(size.1) * scale).round() as i32,
                );
                debug!(name, ?size, ?mode, "output follows its host window");
                state.set_output_mode(&name, mode);
            }
        }
    }
}

impl CompositorHandler for Host {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(w) = self.window_of(surface) {
            w.in_flight = false;
        }
    }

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

impl OutputHandler for Host {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for Host {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.closed = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let Some(w) = self
            .windows
            .iter_mut()
            .find(|w| w.window.wl_surface() == window.wl_surface())
        else {
            return;
        };
        if let (Some(width), Some(height)) = configure.new_size {
            let size = (
                i32::try_from(width.get()).unwrap_or(i32::MAX),
                i32::try_from(height.get()).unwrap_or(i32::MAX),
            );
            if size != w.size {
                w.size = size;
                w.shown = None;
            }
        }
        if !w.configured {
            w.configured = true;
            w.shown = None;
        }
    }
}

impl ShmHandler for Host {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for Host {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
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
            let pointer = seat.get_pointer(qh, ());
            self.cursor_device = self
                .cursor_shapes
                .as_ref()
                .map(|m| m.get_pointer(&pointer, qh, ()));
            self.pointer = Some(pointer);
        }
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
            if let Some(d) = self.cursor_device.take() {
                d.destroy();
            }
            p.release();
            self.pointer_on = None;
        }
        if capability == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl Dispatch<wl_pointer::WlPointer, ()> for Host {
    fn event(
        host: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Before version 5 there are no frame events: each wheel event stands alone.
        let framed = pointer.version() >= 5;
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                let Some(output) = host.window_of(&surface).map(|w| w.output.clone()) else {
                    return;
                };
                host.pointer_on = Some((output.clone(), serial));
                host.input.push(Input::Motion {
                    output,
                    at: (surface_x, surface_y),
                    time: 0,
                });
            }
            wl_pointer::Event::Leave { .. } => host.pointer_on = None,
            wl_pointer::Event::Motion {
                time,
                surface_x,
                surface_y,
            } => {
                if let Some((output, _)) = &host.pointer_on {
                    host.input.push(Input::Motion {
                        output: output.clone(),
                        at: (surface_x, surface_y),
                        time,
                    });
                }
            }
            wl_pointer::Event::Button {
                time,
                button,
                state,
                ..
            } => host.input.push(Input::Button {
                button,
                pressed: state == WEnum::Value(wl_pointer::ButtonState::Pressed),
                time,
            }),
            wl_pointer::Event::Axis { time, axis, value } => {
                let horizontal = axis == WEnum::Value(wl_pointer::Axis::HorizontalScroll);
                host.axis_time = time;
                match host.axis.iter_mut().find(|a| a.0 == horizontal) {
                    Some(a) => a.1 += value,
                    None => host.axis.push((horizontal, value, None)),
                }
                if !framed {
                    host.flush_axis();
                }
            }
            wl_pointer::Event::AxisValue120 { axis, value120 } => {
                let horizontal = axis == WEnum::Value(wl_pointer::Axis::HorizontalScroll);
                match host.axis.iter_mut().find(|a| a.0 == horizontal) {
                    Some(a) => a.2 = Some(a.2.unwrap_or(0) + value120),
                    None => host.axis.push((horizontal, 0.0, Some(value120))),
                }
            }
            wl_pointer::Event::Frame => host.flush_axis(),
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Host {
    fn event(
        host: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                time, key, state, ..
            } => {
                let pressed = match state {
                    WEnum::Value(wl_keyboard::KeyState::Pressed) => true,
                    WEnum::Value(wl_keyboard::KeyState::Released) => false,
                    // The compositor repeats keys for its own clients.
                    _ => return,
                };
                if pressed {
                    if !host.keys_down.contains(&key) {
                        host.keys_down.push(key);
                    }
                } else {
                    host.keys_down.retain(|k| *k != key);
                }
                host.input.push(Input::Key {
                    code: key,
                    pressed,
                    time,
                });
            }
            // Keys held when the window loses the keyboard are let go, so none stays down.
            wl_keyboard::Event::Leave { .. } => {
                for code in std::mem::take(&mut host.keys_down) {
                    host.input.push(Input::Key {
                        code,
                        pressed: false,
                        time: 0,
                    });
                }
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(Host: ignore WpCursorShapeManagerV1);
wayland_client::delegate_noop!(Host: ignore WpCursorShapeDeviceV1);

impl ProvidesRegistryState for Host {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Host);
delegate_output!(Host);
delegate_shm!(Host);
delegate_seat!(Host);
delegate_xdg_shell!(Host);
delegate_xdg_window!(Host);
delegate_registry!(Host);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_names_map_to_shapes() {
        assert_eq!(shape("text"), Shape::Text);
        assert_eq!(shape("nwse-resize"), Shape::NwseResize);
        assert_eq!(shape("no-such-cursor"), Shape::Default);
    }
}
