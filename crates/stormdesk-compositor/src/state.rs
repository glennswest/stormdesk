//! Compositor core state: the Wayland globals and the window policy hooks (ADR-0003).
//!
//! Backend-independent. The headless backend (COMP-001, `crate::headless`) drives it today; the
//! winit and DRM/KMS backends drive the same state.
//!
//! Window management (COMP-005..008) lives here too. A backend feeds input through
//! [`State::pointer_motion`], [`State::pointer_button`] and [`State::key`]; the compositor decides
//! what it means:
//! - a press on a window focuses and raises it (COMP-005); nothing else moves focus, except an
//!   xdg-activation token asked for with the serial of the user's latest input (and
//!   [`State::activate`], which the window list calls for a click on its button);
//! - Super+drag moves, Super+right-drag and a drag in the 8 px border around a window resize, and a
//!   client's own move and resize requests (its title bar) do the same (COMP-006);
//! - a client's maximize request and Super+Up maximize into the usable area, and its unmaximize
//!   request and Super+Down restore the geometry it had before (COMP-007);
//! - a client's minimize request hides the window until [`State::activate`] restores it (COMP-008).
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use smithay::backend::input::{ButtonState, KeyState};
use smithay::backend::renderer::utils::{RendererSurfaceStateUserData, on_commit_buffer_handler};
use smithay::desktop::{LayerSurface, Space, Window, WindowSurfaceType, layer_map_for_output};
use smithay::input::keyboard::{FilterResult, KeyboardHandle, Keycode, Keysym, XkbConfig};
use smithay::input::pointer::{ButtonEvent, CursorImageStatus, MotionEvent, PointerHandle};
use smithay::input::touch::{DownEvent, MotionEvent as TouchMotion, TouchHandle, UpEvent};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_data_device_manager::DndAction;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{IsAlive, Logical, Point, SERIAL_COUNTER, Serial, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, SUBSURFACE_ROLE,
    SubsurfaceCachedState, SurfaceData, TraversalAction, get_parent, is_sync_subsurface,
    with_states, with_surface_tree_upward,
};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::fractional_scale::{
    FractionalScaleHandler, FractionalScaleManagerState, with_fractional_scale,
};
use smithay::wayland::input_method::{
    InputMethodHandler, InputMethodManagerState, PopupSurface as ImePopup,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    default_action_chooser, request_data_device_client_selection, set_data_device_focus,
    set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, request_primary_client_selection,
    set_primary_focus, set_primary_selection,
};
use smithay::wayland::selection::{SelectionHandler, SelectionTarget};
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
    WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
    XdgShellState, XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::text_input::TextInputManagerState;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::{
    delegate_compositor, delegate_cursor_shape, delegate_data_device, delegate_fractional_scale,
    delegate_input_method_manager, delegate_layer_shell, delegate_output,
    delegate_primary_selection, delegate_seat, delegate_shm, delegate_text_input_manager,
    delegate_viewporter, delegate_xdg_activation, delegate_xdg_shell,
};
use tracing::{debug, warn};

use crate::backend::shm::{ShmImage, copy_buffer};
pub use crate::policy::Edges;
use crate::policy::{self, Rect};
use smithay::reexports::wayland_server::protocol::wl_shm::Format;

/// Linux input event codes (`linux/input-event-codes.h`) the compositor acts on.
pub mod codes {
    /// The left mouse button.
    pub const BTN_LEFT: u32 = 0x110;
    /// The right mouse button.
    pub const BTN_RIGHT: u32 = 0x111;
    /// The left Super key.
    pub const KEY_LEFTMETA: u32 = 125;
    pub const KEY_UP: u32 = 103;
    pub const KEY_DOWN: u32 = 108;
}

/// How long an xdg-activation token stays good after it was handed out.
const TOKEN_LIFETIME: Duration = Duration::from_secs(10);

/// Errors setting up the compositor state.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("keyboard: {0}")]
    Keyboard(String),
}

/// Per-client data. Every client the compositor accepts is inserted with one.
#[derive(Debug, Default)]
pub struct ClientState {
    pub compositor: CompositorClientState,
    /// The client's process, as its socket said when it connected.
    pub pid: Option<u32>,
}

impl ClientState {
    /// The state of a client connecting on `stream`.
    pub fn for_stream(stream: &std::os::unix::net::UnixStream) -> Self {
        let pid = rustix::net::sockopt::socket_peercred(stream)
            .ok()
            .and_then(|c| u32::try_from(c.pid.as_raw_pid()).ok());
        Self {
            compositor: CompositorClientState::default(),
            pid,
        }
    }
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// Used only for a client that was not inserted with [`ClientState`], which this crate never does.
static FALLBACK_CLIENT_STATE: LazyLock<CompositorClientState> =
    LazyLock::new(CompositorClientState::default);

/// A toplevel as the compositor manages it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    /// The compositor's id for the window, for [`State::activate`]. Never reused.
    pub id: u64,
    pub app_id: Option<String>,
    pub title: Option<String>,
    /// Window geometry in global logical coordinates. For a minimized window, where it was.
    pub geometry: Rect,
    /// Whether it has keyboard focus (and is shown as active).
    pub focused: bool,
    /// Whether it is maximized (COMP-007).
    pub maximized: bool,
    /// The size of the buffer it last committed, in pixels, and the size the surface shows it
    /// at, in logical pixels (they differ at a scale other than 1).
    pub buffer_pixels: Option<(i32, i32)>,
    pub surface_size: Option<(i32, i32)>,
}

/// What the pointer shows, as the client over it last set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerCursor {
    Hidden,
    /// A named shape (cursor-shape-v1), by its CSS name.
    Named(String),
    /// A surface the client draws, of this size in logical pixels once it has a buffer.
    Image(Option<(i32, i32)>),
}

/// What the compositor keeps with each toplevel.
#[derive(Debug, Default)]
struct WmData {
    id: u64,
    /// COMP-007: while maximized, the geometry to restore.
    restore: Option<Rect>,
    /// COMP-008: while minimized, where the window was.
    minimized_at: Option<Rect>,
    /// COMP-006: an interactive resize from `start` moving `edges`, last asking for `requested`.
    /// The edges that do not move stay put as the client's new sizes arrive.
    resize: Option<Resize>,
    /// The client asked to be maximized before it mapped.
    maximize_on_map: bool,
    /// The client was activated with a good token before it mapped.
    focus_on_map: bool,
}

#[derive(Debug, Clone, Copy)]
struct Resize {
    start: Rect,
    edges: Edges,
    requested: (i32, i32),
}

fn with_wm<T>(window: &Window, f: impl FnOnce(&mut WmData) -> T) -> T {
    let map = window.user_data();
    map.insert_if_missing(|| RefCell::new(WmData::default()));
    match map.get::<RefCell<WmData>>() {
        Some(cell) => f(&mut cell.borrow_mut()),
        None => f(&mut WmData::default()),
    }
}

/// An interactive move or resize the compositor is running with the pointer (COMP-006).
#[derive(Debug)]
struct Grab {
    window: Window,
    /// The button that started it; its release ends it.
    button: u32,
    /// The pointer where it started.
    origin: (f64, f64),
    kind: GrabKind,
    /// The press went to the client (which then asked for the move), so the release goes too.
    forwarded: bool,
}

#[derive(Debug, Clone, Copy)]
enum GrabKind {
    Move { start: Rect },
    Resize { start: Rect, edges: Edges },
}

/// What a shortcut the compositor keeps for itself does.
#[derive(Debug, Clone, Copy)]
enum KeyAction {
    Maximize,
    Restore,
}

/// A layer-shell surface as the compositor arranged it.
#[derive(Debug, Clone)]
pub struct LayerInfo {
    pub namespace: String,
    pub layer: Layer,
    pub anchor: Edges,
    /// The exclusive zone the client asked for, in logical px; 0 when it asked for none.
    pub exclusive_zone: i32,
    /// Geometry relative to its output, in logical px.
    pub geometry: Rect,
    /// The content of the last committed shm buffer, if any.
    pub buffer: Option<ShmImage>,
}

/// What the output shows where nothing is drawn, in screenshots.
const EMPTY: u32 = 0xff20_2020;

/// Where a surface sits relative to its parent: a subsurface's offset, else none.
fn subsurface_offset(states: &SurfaceData) -> Point<i32, Logical> {
    if states.role == Some(SUBSURFACE_ROLE) {
        states
            .cached_state
            .get::<SubsurfaceCachedState>()
            .current()
            .location
    } else {
        (0, 0).into()
    }
}

/// Paint a surface and its subsurfaces, at `at`, onto `canvas` (`size`, premultiplied ARGB).
/// A buffer drawn at a scale is sampled down to the surface's logical size.
fn paint_tree(canvas: &mut [u32], size: (i32, i32), surface: &WlSurface, at: Point<i32, Logical>) {
    // Upward: bottom to top, so each surface is painted over the ones below it.
    with_surface_tree_upward(
        surface,
        at,
        |_, states, loc| TraversalAction::DoChildren(*loc + subsurface_offset(states)),
        |_, states, loc| {
            let loc = *loc + subsurface_offset(states);
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
                return;
            };
            let Ok(data) = data.lock() else {
                return;
            };
            let Some(image) = data.buffer().and_then(|b| copy_buffer(b)) else {
                return;
            };
            let (w, h) = data
                .surface_size()
                .map_or((image.width, image.height), |s| (s.w, s.h));
            if w <= 0 || h <= 0 {
                return;
            }
            for y in 0..h {
                let py = loc.y + y;
                if py < 0 || py >= size.1 {
                    continue;
                }
                for x in 0..w {
                    let px = loc.x + x;
                    if px < 0 || px >= size.0 {
                        continue;
                    }
                    let Some(src) = image.argb(x * image.width / w, y * image.height / h) else {
                        continue;
                    };
                    if let Some(c) = usize::try_from(py * size.0 + px)
                        .ok()
                        .and_then(|i| canvas.get_mut(i))
                    {
                        *c = over(src, *c);
                    }
                }
            }
        },
        |_, _, _| true,
    );
}

/// Premultiplied `src` over `dst`.
fn over(src: u32, dst: u32) -> u32 {
    let keep = 255 - (src >> 24);
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let s = (src >> shift) & 0xff;
        let d = (dst >> shift) & 0xff;
        out |= (s + d * keep / 255).min(255) << shift;
    }
    out
}

/// One surface of a window, as [`State::window_surfaces`] lists them: its place relative to the
/// window's main surface and the size of the buffer it shows, if any.
pub type SurfaceView = ((i32, i32), Option<(i32, i32)>);

/// A width and a height.
type Size = (i32, i32);

/// A surface's buffer size in pixels and its size on screen in logical pixels.
fn sizes(surface: &WlSurface) -> (Option<Size>, Option<Size>) {
    with_states(surface, |states| {
        let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
            return (None, None);
        };
        let Ok(data) = data.lock() else {
            return (None, None);
        };
        let scale = data.buffer_scale();
        (
            data.buffer_size().map(|s| (s.w * scale, s.h * scale)),
            data.surface_size().map(|s| (s.w, s.h)),
        )
    })
}

fn to_rect(r: smithay::utils::Rectangle<i32, smithay::utils::Logical>) -> Rect {
    Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h)
}

/// The compositor's state: Wayland globals, the window space and the one output.
pub struct State {
    pub display_handle: DisplayHandle,
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<State>,
    pub xdg_activation_state: XdgActivationState,
    /// The clipboard and the primary selection (#69): offered to the client with keyboard focus.
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    /// Text input for clients, and the input method that composes it (#70).
    pub text_input_state: TextInputManagerState,
    pub input_method_state: InputMethodManagerState,
    /// The processes that may be the seat's input method (#75).
    input_method_pids: Arc<Mutex<HashSet<u32>>>,
    /// Fractional scales and viewports (#72), touch, cursor shapes and drags (#73).
    pub fractional_scale_state: FractionalScaleManagerState,
    pub viewporter_state: ViewporterState,
    pub cursor_shape_state: CursorShapeManagerState,
    touch: TouchHandle<State>,
    cursor: CursorImageStatus,
    drags_started: u32,
    /// The action the window under the drag last chose; empty while none takes it.
    drag_choice: DndAction,
    /// The input method's popups (candidate lists), placed by its text field. They are drawn
    /// with the other surfaces once the compositor draws to a display (#6).
    ime_popups: Vec<ImePopup>,
    /// The one seat, with a pointer and a keyboard the backend feeds.
    pub seat: Seat<State>,
    pointer: PointerHandle<State>,
    keyboard: KeyboardHandle<State>,
    pub space: Space<Window>,
    /// Toplevels that exist but have not committed a buffer yet, so are not placed.
    pub unmapped: Vec<Window>,
    /// Minimized toplevels (COMP-008), oldest first: out of the space until activated.
    minimized: Vec<Window>,
    pub output: Output,
    next_window_id: u64,
    /// Buttons held down.
    buttons: Vec<u32>,
    /// The serial and button of the last press a client was sent.
    last_press: Option<(Serial, u32)>,
    /// The serial of the latest input event a client was sent, and that client (COMP-005).
    last_input: Option<(Serial, ClientId)>,
    /// The time of the latest input event, for events the compositor makes itself.
    last_time: u32,
    grab: Option<Grab>,
    /// The usable area maximized windows were last fitted to.
    last_usable: Rect,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("output", &self.output.name())
            .field("windows", &self.space.elements().count())
            .field("unmapped", &self.unmapped.len())
            .finish_non_exhaustive()
    }
}

impl State {
    /// Create the globals on `dh` and one output of `size` physical pixels at scale 1.
    pub fn new(dh: &DisplayHandle, size: (i32, i32)) -> Result<Self, StateError> {
        let compositor_state = CompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);
        let xdg_activation_state = XdgActivationState::new::<Self>(dh);
        let data_device_state = DataDeviceState::new::<Self>(dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(dh);
        let text_input_state = TextInputManagerState::new::<Self>(dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(dh);
        let viewporter_state = ViewporterState::new::<Self>(dh);
        let cursor_shape_state = CursorShapeManagerState::new::<Self>(dh);
        // Only a process the compositor allowed (the input method it launched) sees the input
        // method manager: an input method reads every focused field and types into it (#75).
        let input_method_pids: Arc<Mutex<HashSet<u32>>> = Arc::default();
        let allowed = Arc::clone(&input_method_pids);
        // The filter runs inside the display's dispatch, so it reads the pid kept when the client
        // connected rather than asking the display.
        let input_method_state = InputMethodManagerState::new::<Self, _>(dh, move |client| {
            let Some(pid) = client.get_data::<ClientState>().and_then(|c| c.pid) else {
                return false;
            };
            allowed.lock().is_ok_and(|pids| pids.contains(&pid))
        });
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "seat0");
        let pointer = seat.add_pointer();
        let touch = seat.add_touch();
        let keyboard = seat
            .add_keyboard(XkbConfig::default(), 600, 25)
            .map_err(|e| StateError::Keyboard(e.to_string()))?;

        let output = Output::new(
            "headless-1".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "stormdesk".into(),
                model: "headless".into(),
            },
        );
        let mode = Mode {
            size: size.into(),
            refresh: 60_000,
        };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);
        let _global = output.create_global::<Self>(dh);

        let mut space = Space::default();
        space.map_output(&output, (0, 0));

        let last_usable = Rect::new(0, 0, size.0, size.1);
        Ok(Self {
            display_handle: dh.clone(),
            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            xdg_activation_state,
            data_device_state,
            primary_selection_state,
            text_input_state,
            input_method_state,
            input_method_pids,
            ime_popups: Vec::new(),
            fractional_scale_state,
            viewporter_state,
            cursor_shape_state,
            touch,
            cursor: CursorImageStatus::default_named(),
            drags_started: 0,
            drag_choice: DndAction::empty(),
            seat,
            pointer,
            keyboard,
            space,
            unmapped: Vec::new(),
            minimized: Vec::new(),
            output,
            next_window_id: 1,
            buttons: Vec::new(),
            last_press: None,
            last_input: None,
            last_time: 0,
            grab: None,
            last_usable,
        })
    }

    /// The output's area minus the exclusive zones of its layer surfaces (COMP-010).
    pub fn usable_area(&self) -> Rect {
        to_rect(layer_map_for_output(&self.output).non_exclusive_zone())
    }

    /// The mapped toplevels, bottom to top.
    pub fn windows(&self) -> Vec<WindowInfo> {
        let focused = self.focused_window();
        self.space
            .elements()
            .filter_map(|w| {
                let geometry = self.window_rect(w)?;
                Some(self.info(w, geometry, focused.as_ref() == Some(w)))
            })
            .collect()
    }

    /// The minimized toplevels (COMP-008), oldest first, each with where it was.
    pub fn minimized(&self) -> Vec<WindowInfo> {
        self.minimized
            .iter()
            .map(|w| {
                let geometry = with_wm(w, |d| d.minimized_at).unwrap_or(Rect::new(0, 0, 0, 0));
                self.info(w, geometry, false)
            })
            .collect()
    }

    /// The surfaces of window `id`, bottom to top: each one's place relative to the window's
    /// main surface and the size of the buffer it shows, if any.
    pub fn window_surfaces(&self, id: u64) -> Vec<SurfaceView> {
        let mut out = Vec::new();
        let Some(t) = self.window_by_id(id).and_then(|w| w.toplevel().cloned()) else {
            return out;
        };
        with_surface_tree_upward(
            t.wl_surface(),
            Point::<i32, Logical>::from((0, 0)),
            |_, states, loc| TraversalAction::DoChildren(*loc + subsurface_offset(states)),
            |_, states, loc| {
                let loc = *loc + subsurface_offset(states);
                let size = states
                    .data_map
                    .get::<RendererSurfaceStateUserData>()
                    .and_then(|d| d.lock().ok()?.surface_size())
                    .map(|s| (s.w, s.h));
                out.push(((loc.x, loc.y), size));
            },
            |_, _, _| true,
        );
        out
    }

    /// The id of the window with keyboard focus.
    pub fn focused(&self) -> Option<u64> {
        self.focused_window().map(|w| with_wm(&w, |d| d.id))
    }

    fn info(&self, w: &Window, geometry: Rect, focused: bool) -> WindowInfo {
        let (app_id, title) = w
            .toplevel()
            .map(|t| {
                with_states(t.wl_surface(), |states| {
                    states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok())
                        .map(|d| (d.app_id.clone(), d.title.clone()))
                        .unwrap_or_default()
                })
            })
            .unwrap_or_default();
        let (id, maximized) = with_wm(w, |d| (d.id, d.restore.is_some()));
        let (buffer_pixels, surface_size) = w
            .toplevel()
            .map(|t| sizes(t.wl_surface()))
            .unwrap_or_default();
        WindowInfo {
            id,
            app_id,
            title,
            geometry,
            focused,
            maximized,
            buffer_pixels,
            surface_size,
        }
    }

    /// A mapped window's geometry in global logical coordinates.
    fn window_rect(&self, w: &Window) -> Option<Rect> {
        self.space.element_geometry(w).map(to_rect)
    }

    fn focused_window(&self) -> Option<Window> {
        let surface = self.keyboard.current_focus()?;
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &surface))
            .cloned()
    }

    fn mapped_window(&self, surface: &WlSurface) -> Option<Window> {
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .cloned()
    }

    fn window_by_id(&self, id: u64) -> Option<Window> {
        self.space
            .elements()
            .chain(self.minimized.iter())
            .find(|w| with_wm(w, |d| d.id) == id)
            .cloned()
    }

    /// Move a mapped window so its geometry starts at `loc`. It goes on top of the stack.
    fn place_at(&mut self, window: &Window, loc: (i32, i32)) {
        self.space.map_element(window.clone(), loc, false);
    }

    /// COMP-005: give `window` keyboard focus, show it active and raise it to the top.
    fn focus_window(&mut self, window: &Window, serial: Serial) {
        self.space.raise_element(window, true);
        self.send_activation_states();
        let surface = window.toplevel().map(|t| t.wl_surface().clone());
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, surface, serial);
    }

    fn clear_focus(&mut self, serial: Serial) {
        for w in self.space.elements() {
            w.set_activated(false);
        }
        self.send_activation_states();
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, None, serial);
    }

    fn send_activation_states(&self) {
        for w in self.space.elements().chain(self.minimized.iter()) {
            if let Some(t) = w.toplevel() {
                t.send_pending_configure();
            }
        }
    }

    /// COMP-008: restore `id` if it is minimized, then focus and raise it. This is what the window
    /// list does for a click on a window's button, and what a good activation token does. Returns
    /// whether there was such a window.
    pub fn activate(&mut self, id: u64) -> bool {
        let Some(window) = self.window_by_id(id) else {
            return false;
        };
        self.unminimize(&window);
        self.focus_window(&window, SERIAL_COUNTER.next_serial());
        self.refocus_pointer();
        true
    }

    /// COMP-008: hide a mapped window. If it had focus, nothing has focus after: focus moves only
    /// to a window the user acts on (COMP-005).
    fn minimize(&mut self, window: &Window) {
        let Some(rect) = self.window_rect(window) else {
            return;
        };
        if self.grab.as_ref().is_some_and(|g| &g.window == window) {
            self.grab = None;
        }
        let had_focus = self.focused_window().as_ref() == Some(window);
        with_wm(window, |d| d.minimized_at = Some(rect));
        self.space.unmap_elem(window);
        window.set_activated(false);
        self.minimized.push(window.clone());
        if had_focus {
            self.clear_focus(SERIAL_COUNTER.next_serial());
        } else {
            self.send_activation_states();
        }
        self.refocus_pointer();
    }

    fn unminimize(&mut self, window: &Window) {
        let Some(idx) = self.minimized.iter().position(|w| w == window) else {
            return;
        };
        let window = self.minimized.remove(idx);
        let at = with_wm(&window, |d| d.minimized_at.take());
        let loc = at.map_or_else(|| (self.last_usable.x, self.last_usable.y), |r| (r.x, r.y));
        self.place_at(&window, loc);
    }

    /// COMP-007: fill the usable area, remembering the geometry to restore.
    fn maximize(&mut self, window: &Window) {
        let Some(current) = self.window_rect(window) else {
            return;
        };
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        with_wm(window, |d| {
            if d.restore.is_none() {
                d.restore = Some(current);
            }
            d.resize = None;
        });
        let usable = self.usable_area();
        toplevel.with_pending_state(|s| {
            s.states.set(xdg_toplevel::State::Maximized);
            s.size = Some((usable.w, usable.h).into());
        });
        toplevel.send_pending_configure();
        self.place_at(window, (usable.x, usable.y));
    }

    /// COMP-007: go back to the geometry the window had before it was maximized.
    fn unmaximize(&mut self, window: &Window) {
        let Some(restore) = with_wm(window, |d| d.restore.take()) else {
            return;
        };
        self.unmaximize_to(window, restore);
    }

    fn unmaximize_to(&mut self, window: &Window, rect: Rect) {
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| {
                s.states.unset(xdg_toplevel::State::Maximized);
                s.size = Some((rect.w, rect.h).into());
            });
            toplevel.send_pending_configure();
        }
        if self.window_rect(window).is_some() {
            self.place_at(window, (rect.x, rect.y));
        }
    }

    /// COMP-010: keep maximized windows filling the usable area when exclusive zones change.
    fn refit_maximized(&mut self) {
        let usable = self.usable_area();
        if usable == self.last_usable {
            return;
        }
        self.last_usable = usable;
        let maximized: Vec<Window> = self
            .space
            .elements()
            .filter(|w| with_wm(w, |d| d.restore.is_some()))
            .cloned()
            .collect();
        for w in maximized {
            if let Some(t) = w.toplevel() {
                t.with_pending_state(|s| s.size = Some((usable.w, usable.h).into()));
                t.send_pending_configure();
            }
            self.place_at(&w, (usable.x, usable.y));
        }
    }

    /// The surface under `p` (global logical px) and where its origin is: overlay and top layer
    /// surfaces, then windows top to bottom, then bottom and background layer surfaces.
    fn surface_under(&self, p: (f64, f64)) -> Option<(WlSurface, Point<f64, Logical>)> {
        let point: Point<f64, Logical> = p.into();
        let map = layer_map_for_output(&self.output);
        let layer_hit = |layer: Layer| {
            let l = map.layer_under(layer, point)?;
            let origin = map.layer_geometry(l)?.loc;
            let (surface, loc) =
                l.surface_under(point - origin.to_f64(), WindowSurfaceType::ALL)?;
            Some((surface, (origin + loc).to_f64()))
        };
        if let Some(hit) = layer_hit(Layer::Overlay).or_else(|| layer_hit(Layer::Top)) {
            return Some(hit);
        }
        if let Some((window, render)) = self.space.element_under(point)
            && let Some((surface, loc)) =
                window.surface_under(point - render.to_f64(), WindowSurfaceType::ALL)
        {
            return Some((surface, (render + loc).to_f64()));
        }
        layer_hit(Layer::Bottom).or_else(|| layer_hit(Layer::Background))
    }

    /// Whether a layer surface above the windows is under `p` (it takes the press, not a window).
    fn upper_layer_under(&self, p: (f64, f64)) -> bool {
        let map = layer_map_for_output(&self.output);
        map.layer_under(Layer::Overlay, p).is_some() || map.layer_under(Layer::Top, p).is_some()
    }

    /// The window a press at `p` lands on, and the resize edges when it lands in the window's
    /// border (COMP-006) rather than on the window. Top of the stack first.
    fn window_hit(&self, p: (f64, f64)) -> Option<(Window, Option<Edges>)> {
        for w in self.space.elements().rev() {
            let Some(rect) = self.window_rect(w) else {
                continue;
            };
            if rect.contains(p) {
                return Some((w.clone(), None));
            }
            if let Some(edges) = policy::border_edges(rect, p) {
                return Some((w.clone(), Some(edges)));
            }
        }
        None
    }

    fn pointer_location(&self) -> (f64, f64) {
        let p = self.pointer.current_location();
        (p.x, p.y)
    }

    /// Tell clients where the pointer is again after windows moved under it.
    fn refocus_pointer(&mut self) {
        if self.grab.is_some() {
            return;
        }
        let p = self.pointer_location();
        let focus = self.surface_under(p);
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: p.into(),
                serial: SERIAL_COUNTER.next_serial(),
                time: self.last_time,
            },
        );
        pointer.frame(self);
    }

    /// The pointer moved to `p`, in global logical px, at `time` ms.
    pub fn pointer_motion(&mut self, p: (f64, f64), time: u32) {
        self.last_time = time;
        let serial = SERIAL_COUNTER.next_serial();
        let pointer = self.pointer.clone();
        if let Some(grab) = &self.grab {
            let (window, kind) = (grab.window.clone(), grab.kind);
            let delta = (
                (p.0 - grab.origin.0).round() as i32,
                (p.1 - grab.origin.1).round() as i32,
            );
            match kind {
                GrabKind::Move { start } => {
                    self.place_at(&window, (start.x + delta.0, start.y + delta.1));
                }
                GrabKind::Resize { start, edges } => self.resize_to(&window, start, edges, delta),
            }
            // The pointer itself moves, but no client hears of it until the grab ends.
            pointer.motion(
                self,
                None,
                &MotionEvent {
                    location: p.into(),
                    serial,
                    time,
                },
            );
            pointer.frame(self);
            return;
        }
        let focus = self.surface_under(p);
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: p.into(),
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    fn resize_to(&mut self, window: &Window, start: Rect, edges: Edges, delta: (i32, i32)) {
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        let (min, max) = size_limits(toplevel.wl_surface());
        let target = policy::resize_rect(start, edges, delta, min, max);
        with_wm(window, |d| {
            d.resize = Some(Resize {
                start,
                edges,
                requested: (target.w, target.h),
            });
        });
        toplevel.with_pending_state(|s| s.size = Some((target.w, target.h).into()));
        toplevel.send_pending_configure();
    }

    /// A button changed state at `time` ms: `button` is a Linux input code ([`codes`]).
    pub fn pointer_button(&mut self, button: u32, pressed: bool, time: u32) {
        self.last_time = time;
        let serial = SERIAL_COUNTER.next_serial();
        if pressed {
            if !self.buttons.contains(&button) {
                self.buttons.push(button);
            }
            if self.grab.is_some() || !self.press(button) {
                return;
            }
        } else {
            self.buttons.retain(|b| *b != button);
            if let Some(grab) = &self.grab {
                // Other buttons pressed during a grab never reached a client.
                if grab.button != button {
                    return;
                }
                if !grab.forwarded {
                    self.end_grab();
                    return;
                }
            }
        }
        let state = if pressed {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        };
        let pointer = self.pointer.clone();
        pointer.button(
            self,
            &ButtonEvent {
                serial,
                time,
                button,
                state,
            },
        );
        pointer.frame(self);
        if pressed {
            self.last_press = Some((serial, button));
            if let Some(client) = pointer
                .current_focus()
                .and_then(|s| s.client())
                .map(|c| c.id())
            {
                self.last_input = Some((serial, client));
            }
        } else if self.grab.as_ref().is_some_and(|g| g.button == button) {
            self.end_grab();
        }
    }

    /// Decide what a press does. Returns whether the client under the pointer gets it.
    fn press(&mut self, button: u32) -> bool {
        let p = self.pointer_location();
        if self.upper_layer_under(p) {
            return true;
        }
        let Some((window, border)) = self.window_hit(p) else {
            return true;
        };
        let Some(rect) = self.window_rect(&window) else {
            return true;
        };
        self.focus_window(&window, SERIAL_COUNTER.next_serial());
        let maximized = with_wm(&window, |d| d.restore.is_some());
        let super_held = self.keyboard.modifier_state().logo;
        let kind = match (border, super_held, button) {
            (Some(edges), _, codes::BTN_LEFT) if !maximized => {
                Some(GrabKind::Resize { start: rect, edges })
            }
            (None, true, codes::BTN_LEFT) => Some(GrabKind::Move { start: rect }),
            (None, true, codes::BTN_RIGHT) if !maximized => Some(GrabKind::Resize {
                start: rect,
                edges: policy::grab_edges(rect, p),
            }),
            _ => None,
        };
        match kind {
            Some(kind) => {
                self.start_grab(window, button, kind, false);
                false
            }
            // A press in the border that starts nothing goes nowhere: no surface is there.
            None => border.is_none(),
        }
    }

    fn start_grab(&mut self, window: Window, button: u32, kind: GrabKind, forwarded: bool) {
        let p = self.pointer_location();
        let kind = match kind {
            // COMP-007: dragging a maximized window restores it under the pointer.
            GrabKind::Move { start } => match with_wm(&window, |d| d.restore.take()) {
                Some(restore) => {
                    let rect = policy::unmaximize_under_pointer(start, restore, p);
                    self.unmaximize_to(&window, rect);
                    GrabKind::Move { start: rect }
                }
                None => GrabKind::Move { start },
            },
            GrabKind::Resize { start, edges } => {
                if let Some(t) = window.toplevel() {
                    t.with_pending_state(|s| s.states.set(xdg_toplevel::State::Resizing));
                    t.send_pending_configure();
                }
                GrabKind::Resize { start, edges }
            }
        };
        self.grab = Some(Grab {
            window,
            button,
            origin: p,
            kind,
            forwarded,
        });
    }

    fn end_grab(&mut self) {
        let Some(grab) = self.grab.take() else {
            return;
        };
        if matches!(grab.kind, GrabKind::Resize { .. })
            && let Some(t) = grab.window.toplevel()
        {
            t.with_pending_state(|s| s.states.unset(xdg_toplevel::State::Resizing));
            t.send_pending_configure();
        }
        self.refocus_pointer();
    }

    /// A client asked for an interactive move or resize: it may have one only while the button of
    /// the press it was sent with `serial` is still down (its title bar or border was pressed).
    fn client_grab(&mut self, surface: &ToplevelSurface, serial: Serial, kind: GrabKind) {
        let Some((press_serial, button)) = self.last_press else {
            return;
        };
        if press_serial != serial || !self.buttons.contains(&button) || self.grab.is_some() {
            return;
        }
        let Some(window) = self.mapped_window(surface.wl_surface()) else {
            return;
        };
        if matches!(kind, GrabKind::Resize { .. }) && with_wm(&window, |d| d.restore.is_some()) {
            return;
        }
        self.start_grab(window, button, kind, true);
    }

    /// A key changed state at `time` ms: `code` is a Linux input code ([`codes`]).
    pub fn key(&mut self, code: u32, pressed: bool, time: u32) {
        self.last_time = time;
        let serial = SERIAL_COUNTER.next_serial();
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        let keyboard = self.keyboard.clone();
        let action = keyboard.input(
            self,
            Keycode::new(code + 8),
            state,
            serial,
            time,
            |_, mods, sym| {
                if pressed && mods.logo {
                    let sym = sym.modified_sym();
                    if sym == Keysym::Up {
                        return FilterResult::Intercept(Some(KeyAction::Maximize));
                    }
                    if sym == Keysym::Down {
                        return FilterResult::Intercept(Some(KeyAction::Restore));
                    }
                }
                FilterResult::Forward
            },
        );
        match action.flatten() {
            Some(action) => {
                if let Some(window) = self.focused_window() {
                    match action {
                        KeyAction::Maximize => self.maximize(&window),
                        KeyAction::Restore => self.unmaximize(&window),
                    }
                    self.refocus_pointer();
                }
            }
            None => {
                if let Some(client) = keyboard
                    .current_focus()
                    .and_then(|s| s.client())
                    .map(|c| c.id())
                {
                    self.last_input = Some((serial, client));
                }
            }
        }
    }

    /// The layer surfaces on the output, in the order the layer map holds them.
    pub fn layers(&self) -> Vec<LayerInfo> {
        let map = layer_map_for_output(&self.output);
        map.layers()
            .map(|l| {
                let cached = l.cached_state();
                let anchor = Edges {
                    top: cached.anchor.contains(Anchor::TOP),
                    bottom: cached.anchor.contains(Anchor::BOTTOM),
                    left: cached.anchor.contains(Anchor::LEFT),
                    right: cached.anchor.contains(Anchor::RIGHT),
                };
                let exclusive_zone = match cached.exclusive_zone {
                    ExclusiveZone::Exclusive(n) => i32::try_from(n).unwrap_or(i32::MAX),
                    ExclusiveZone::Neutral | ExclusiveZone::DontCare => 0,
                };
                let geometry = map
                    .layer_geometry(l)
                    .map(to_rect)
                    .unwrap_or(Rect::new(0, 0, 0, 0));
                LayerInfo {
                    namespace: l.namespace().to_string(),
                    layer: l.layer(),
                    anchor,
                    exclusive_zone,
                    geometry,
                    buffer: committed_buffer(l.wl_surface()),
                }
            })
            .collect()
    }

    /// Drop destroyed surfaces from the space and the layer map.
    pub fn refresh(&mut self) {
        self.space.refresh();
        self.unmapped.retain(|w| w.alive());
        self.minimized.retain(|w| w.alive());
        if self.grab.as_ref().is_some_and(|g| !g.window.alive()) {
            self.grab = None;
        }
        let mut map = layer_map_for_output(&self.output);
        map.cleanup();
        drop(map);
        self.refit_maximized();
    }

    /// COMP-004: place a toplevel that has just committed its first buffer.
    fn place_and_map(&mut self, window: Window) {
        let geo = window.geometry();
        let usable = self.usable_area();
        let occupied: Vec<Rect> = self
            .space
            .elements()
            .filter_map(|w| self.space.element_geometry(w).map(to_rect))
            .collect();
        let spot = policy::place(usable, (geo.size.w, geo.size.h), &occupied);
        debug!(?spot, "placing toplevel");
        // The element location is where the window geometry goes (the space offsets the surface
        // by the geometry's own origin, for client-side shadows). A new window goes on top but
        // does not take focus unless it was activated with a good token (COMP-005).
        self.space
            .map_element(window.clone(), (spot.x, spot.y), false);
        let (maximize, focus) = with_wm(&window, |d| {
            (
                std::mem::take(&mut d.maximize_on_map),
                std::mem::take(&mut d.focus_on_map),
            )
        });
        if maximize {
            self.maximize(&window);
        }
        if focus {
            self.focus_window(&window, SERIAL_COUNTER.next_serial());
        } else {
            window.set_activated(false);
        }
        self.refocus_pointer();
    }

    /// COMP-006: keep the edges a resize did not move in place as the client's new size arrives.
    fn reanchor(&mut self, window: &Window) {
        let Some(resize) = with_wm(window, |d| d.resize) else {
            return;
        };
        let size = window.geometry().size;
        let rect = policy::anchor_resized(resize.start, resize.edges, (size.w, size.h));
        if self
            .window_rect(window)
            .is_some_and(|r| (r.x, r.y) != (rect.x, rect.y))
        {
            self.place_at(window, (rect.x, rect.y));
        }
        let grabbed = self.grab.as_ref().is_some_and(|g| &g.window == window);
        if !grabbed && (size.w, size.h) == resize.requested {
            with_wm(window, |d| d.resize = None);
        }
    }

    fn toplevel_commit(&mut self, surface: &WlSurface) {
        if let Some(window) = self.mapped_window(surface) {
            window.on_commit();
            self.reanchor(&window);
            return;
        }
        if let Some(window) = self
            .minimized
            .iter()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
        {
            window.on_commit();
            return;
        }
        let Some(idx) = self
            .unmapped
            .iter()
            .position(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
        else {
            return;
        };
        let window = &self.unmapped[idx];
        window.on_commit();
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        if !toplevel.is_initial_configure_sent() {
            let _ = toplevel.send_configure();
            return;
        }
        if has_buffer(surface) {
            let window = self.unmapped.remove(idx);
            self.place_and_map(window);
        }
    }

    fn layer_commit(&mut self, surface: &WlSurface) {
        let mut map = layer_map_for_output(&self.output);
        let Some(layer) = map
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .cloned()
        else {
            return;
        };
        map.arrange();
        drop(map);
        self.refit_maximized();
        let initial_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .and_then(|d| d.lock().ok().map(|d| d.initial_configure_sent))
                .unwrap_or(true)
        });
        if !initial_sent {
            let _ = layer.layer_surface().send_configure();
        }
    }
}

/// The client's minimum and maximum window size; 0 means no limit.
fn size_limits(surface: &WlSurface) -> ((i32, i32), (i32, i32)) {
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let current = cached.current();
        (
            (current.min_size.w, current.min_size.h),
            (current.max_size.w, current.max_size.h),
        )
    })
}

fn has_buffer(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .and_then(|d| d.lock().ok().map(|d| d.buffer().is_some()))
            .unwrap_or(false)
    })
}

fn committed_buffer(surface: &WlSurface) -> Option<ShmImage> {
    with_states(surface, |states| {
        let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
        let guard = data.lock().ok()?;
        let buffer: &WlBuffer = guard.buffer()?;
        copy_buffer(buffer)
    })
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        match client.get_data::<ClientState>() {
            Some(state) => &state.compositor,
            None => LazyLock::force(&FALLBACK_CLIENT_STATE),
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if is_sync_subsurface(surface) {
            return;
        }
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.toplevel_commit(&root);
        self.layer_commit(&root);
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl OutputHandler for State {}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor = image;
    }

    /// The clipboard follows keyboard focus: only the focused client is offered the selection.
    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client.clone());
        set_primary_focus(dh, seat, client);
    }
}

impl SelectionHandler for State {
    /// The text of a selection the compositor holds itself.
    type SelectionUserData = Arc<str>;

    fn send_selection(
        &mut self,
        _ty: SelectionTarget,
        _mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        text: &Arc<str>,
    ) {
        // On a thread, so a client that reads slowly cannot hold up the compositor.
        let text = text.clone();
        std::thread::spawn(move || {
            if let Err(e) = std::fs::File::from(fd).write_all(text.as_bytes()) {
                warn!(%e, "sending the selection");
            }
        });
    }
}

/// The text types a selection the compositor holds is offered in.
const SELECTION_TEXT_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "UTF8_STRING"];

impl State {
    /// Hold `text` as the clipboard (or the primary selection) itself, and offer it to the
    /// focused client (#69).
    pub fn set_selection_text(&mut self, target: SelectionTarget, text: &str) {
        let types = SELECTION_TEXT_TYPES
            .iter()
            .map(|t| (*t).to_owned())
            .collect();
        let text: Arc<str> = text.into();
        match target {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display_handle, &self.seat, types, text);
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display_handle, &self.seat, types, text);
            }
        }
    }

    /// Ask the client that holds the clipboard (or the primary selection) for its text as UTF-8.
    /// It writes to the returned pipe once the request has been sent (the next dispatch). `None`
    /// when no client holds it or it has no UTF-8 text.
    pub fn request_selection_text(
        &mut self,
        target: SelectionTarget,
    ) -> Option<std::io::PipeReader> {
        let (reader, writer) = std::io::pipe().ok()?;
        let mime = SELECTION_TEXT_TYPES[0].to_owned();
        let sent = match target {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime, writer.into()).is_ok()
            }
            SelectionTarget::Primary => {
                request_primary_client_selection(&self.seat, mime, writer.into()).is_ok()
            }
        };
        sent.then_some(reader)
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }

    /// A drop target chose what it would do with a drop: remember it, then choose as usual.
    fn action_choice(&mut self, available: DndAction, preferred: DndAction) -> DndAction {
        let chosen = default_action_chooser(available, preferred);
        self.drag_choice = chosen;
        chosen
    }
}

impl ClientDndGrabHandler for State {
    fn started(
        &mut self,
        _source: Option<smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource>,
        _icon: Option<WlSurface>,
        _seat: Seat<Self>,
    ) {
        self.drags_started += 1;
        self.drag_choice = DndAction::empty();
    }
}

impl TabletSeatHandler for State {}

impl FractionalScaleHandler for State {
    /// A new surface is told the output's scale.
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.output.current_scale().fractional_scale();
        with_states(&surface, |states| {
            with_fractional_scale(states, |f| f.set_preferred_scale(scale));
        });
    }
}

impl State {
    /// Set the output's scale (fractional ones included), and tell every window (#72).
    pub fn set_output_scale(&mut self, scale: f64) {
        self.output
            .change_current_state(None, None, Some(Scale::Fractional(scale)), None);
        let surfaces: Vec<WlSurface> = self
            .space
            .elements()
            .chain(self.unmapped.iter())
            .filter_map(|w| w.toplevel().map(|t| t.wl_surface().clone()))
            .collect();
        for surface in surfaces {
            with_states(&surface, |states| {
                with_fractional_scale(states, |f| f.set_preferred_scale(scale));
            });
        }
    }

    /// What the pointer shows (#73).
    pub fn pointer_cursor(&self) -> PointerCursor {
        match &self.cursor {
            CursorImageStatus::Hidden => PointerCursor::Hidden,
            CursorImageStatus::Named(icon) => PointerCursor::Named(icon.name().to_owned()),
            CursorImageStatus::Surface(surface) => PointerCursor::Image(sizes(surface).1),
        }
    }

    /// The output as a picture: every surface's current buffer composited in stacking order
    /// (background and bottom layers, windows with their subsurfaces, top and overlay layers), at
    /// the output's logical size, ARGB8888 (COMP-001).
    pub fn screenshot(&self) -> ShmImage {
        let area = self.space.output_geometry(&self.output).unwrap_or_default();
        let size = (area.size.w.max(0), area.size.h.max(0));
        let pixels = usize::try_from(size.0 * size.1).unwrap_or(0);
        let mut canvas = vec![EMPTY; pixels];
        let map = layer_map_for_output(&self.output);
        let layers = |canvas: &mut [u32], layer: Layer| {
            for l in map.layers_on(layer) {
                if let Some(g) = map.layer_geometry(l) {
                    paint_tree(canvas, size, l.wl_surface(), g.loc);
                }
            }
        };
        layers(&mut canvas, Layer::Background);
        layers(&mut canvas, Layer::Bottom);
        for w in self.space.elements() {
            if let (Some(loc), Some(t)) = (self.space.element_location(w), w.toplevel()) {
                paint_tree(&mut canvas, size, t.wl_surface(), loc - w.geometry().loc);
            }
        }
        layers(&mut canvas, Layer::Top);
        layers(&mut canvas, Layer::Overlay);
        ShmImage {
            width: size.0,
            height: size.1,
            stride: size.0 * 4,
            format: Format::Argb8888,
            bytes: canvas.iter().flat_map(|p| p.to_le_bytes()).collect(),
        }
    }

    /// Let process `pid` bind the input method manager and become the seat's input method (#75).
    pub fn allow_input_method(&mut self, pid: u32) {
        if let Ok(mut pids) = self.input_method_pids.lock() {
            pids.insert(pid);
        }
    }

    /// The processes that may be the input method.
    pub fn input_method_pids(&self) -> Vec<u32> {
        let mut pids: Vec<u32> = self
            .input_method_pids
            .lock()
            .map(|p| p.iter().copied().collect())
            .unwrap_or_default();
        pids.sort_unstable();
        pids
    }

    /// Take that back, once the process has exited.
    pub fn forget_input_method(&mut self, pid: u32) {
        if let Ok(mut pids) = self.input_method_pids.lock() {
            pids.remove(&pid);
        }
    }

    /// Whether a move or resize grab holds the pointer.
    pub fn grabbing(&self) -> bool {
        self.grab.is_some()
    }

    /// Whether the window under the drag in flight would take a drop.
    pub fn drag_accepted(&self) -> bool {
        !self.drag_choice.is_empty()
    }

    /// How many drag-and-drop operations clients have started.
    pub fn drags_started(&self) -> u32 {
        self.drags_started
    }

    /// A finger goes down at `p` (global logical coordinates).
    pub fn touch_down(&mut self, id: u32, p: (f64, f64), time: u32) {
        let focus = self.surface_under(p);
        let touch = self.touch.clone();
        touch.down(
            self,
            focus,
            &DownEvent {
                slot: Some(id).into(),
                location: p.into(),
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        touch.frame(self);
    }

    /// A finger moves to `p`.
    pub fn touch_motion(&mut self, id: u32, p: (f64, f64), time: u32) {
        let focus = self.surface_under(p);
        let touch = self.touch.clone();
        touch.motion(
            self,
            focus,
            &TouchMotion {
                slot: Some(id).into(),
                location: p.into(),
                time,
            },
        );
        touch.frame(self);
    }

    /// A finger lifts.
    pub fn touch_up(&mut self, id: u32, time: u32) {
        let touch = self.touch.clone();
        touch.up(
            self,
            &UpEvent {
                slot: Some(id).into(),
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        touch.frame(self);
    }
}
impl ServerDndGrabHandler for State {}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: ImePopup) {
        self.ime_popups.push(surface);
    }

    fn dismiss_popup(&mut self, surface: ImePopup) {
        self.ime_popups
            .retain(|p| p.wl_surface() != surface.wl_surface());
    }

    fn popup_repositioned(&mut self, _surface: ImePopup) {}

    /// Where the text field's window is, for placing the popup by its cursor.
    fn parent_geometry(&self, parent: &WlSurface) -> smithay::utils::Rectangle<i32, Logical> {
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == parent))
            .and_then(|w| self.space.element_geometry(w))
            .unwrap_or_default()
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface);
        let id = self.next_window_id;
        self.next_window_id += 1;
        with_wm(&window, |d| d.id = id);
        self.unmapped.push(window);
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        let Some(window) = self.mapped_window(surface.wl_surface()) else {
            return;
        };
        let Some(start) = self.window_rect(&window) else {
            return;
        };
        self.client_grab(&surface, serial, GrabKind::Move { start });
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        use xdg_toplevel::ResizeEdge as E;
        let edges = Edges {
            top: matches!(edges, E::Top | E::TopLeft | E::TopRight),
            bottom: matches!(edges, E::Bottom | E::BottomLeft | E::BottomRight),
            left: matches!(edges, E::Left | E::TopLeft | E::BottomLeft),
            right: matches!(edges, E::Right | E::TopRight | E::BottomRight),
        };
        if edges.is_empty() {
            return;
        }
        let Some(window) = self.mapped_window(surface.wl_surface()) else {
            return;
        };
        let Some(start) = self.window_rect(&window) else {
            return;
        };
        self.client_grab(&surface, serial, GrabKind::Resize { start, edges });
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        match self.mapped_window(surface.wl_surface()) {
            Some(window) => {
                self.maximize(&window);
                self.refocus_pointer();
            }
            None => {
                if let Some(w) = self
                    .unmapped
                    .iter()
                    .find(|w| w.toplevel().is_some_and(|t| t == &surface))
                {
                    with_wm(w, |d| d.maximize_on_map = true);
                }
                // xdg-shell: every maximize request gets a configure.
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
            }
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        match self.mapped_window(surface.wl_surface()) {
            Some(window) => {
                self.unmaximize(&window);
                self.refocus_pointer();
            }
            None => {
                if let Some(w) = self
                    .unmapped
                    .iter()
                    .find(|w| w.toplevel().is_some_and(|t| t == &surface))
                {
                    with_wm(w, |d| d.maximize_on_map = false);
                }
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
            }
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.mapped_window(surface.wl_surface()) {
            self.minimize(&window);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|state| state.geometry = positioner.get_geometry());
        if let Err(e) = surface.send_configure() {
            warn!(%e, "popup configure");
        }
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {
        // Popups take no grab: input reaches them as it reaches any surface, and their client
        // dismisses them.
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| state.geometry = positioner.get_geometry());
        let _ = surface.send_repositioned(token);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.unmapped
            .retain(|w| w.toplevel().is_some_and(|t| t != &surface));
        self.minimized
            .retain(|w| w.toplevel().is_some_and(|t| t != &surface));
        if self
            .grab
            .as_ref()
            .is_some_and(|g| g.window.toplevel().is_some_and(|t| t == &surface))
        {
            self.grab = None;
        }
        let window = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t == &surface))
            .cloned();
        if let Some(window) = window {
            self.space.unmap_elem(&window);
        }
    }
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = output
            .as_ref()
            .and_then(Output::from_resource)
            .unwrap_or(self.output.clone());
        let mut map = layer_map_for_output(&output);
        if let Err(e) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            warn!(%e, "mapping layer surface");
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let mut map = layer_map_for_output(&self.output);
        let layer = map
            .layers()
            .find(|l| l.layer_surface() == &surface)
            .cloned();
        if let Some(layer) = layer {
            map.unmap_layer(&layer);
            map.arrange();
        }
        drop(map);
        self.refit_maximized();
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    /// COMP-005: a token is good only when the client asked for it with the serial of the latest
    /// input event the seat sent, and sent it to that client: the user just acted in it.
    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        self.xdg_activation_state
            .retain_tokens(|_, d| d.timestamp.elapsed() < TOKEN_LIFETIME);
        let Some((serial, _)) = data.serial else {
            return false;
        };
        match (&self.last_input, &data.client_id) {
            (Some((last, client)), Some(asker)) => *last == serial && client == asker,
            _ => false,
        }
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.xdg_activation_state.remove_token(&token);
        if token_data.timestamp.elapsed() >= TOKEN_LIFETIME {
            return;
        }
        let known = self
            .space
            .elements()
            .chain(self.minimized.iter())
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &surface))
            .map(|w| with_wm(w, |d| d.id));
        if let Some(id) = known {
            self.activate(id);
            return;
        }
        if let Some(w) = self
            .unmapped
            .iter()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &surface))
        {
            with_wm(w, |d| d.focus_on_map = true);
        }
    }
}

delegate_compositor!(State);
delegate_xdg_activation!(State);
delegate_shm!(State);
delegate_output!(State);
delegate_seat!(State);
delegate_data_device!(State);
delegate_primary_selection!(State);
delegate_text_input_manager!(State);
delegate_input_method_manager!(State);
delegate_fractional_scale!(State);
delegate_viewporter!(State);
delegate_cursor_shape!(State);
delegate_xdg_shell!(State);
delegate_layer_shell!(State);
