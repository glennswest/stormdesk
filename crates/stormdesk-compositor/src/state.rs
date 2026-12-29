//! Compositor core state: the Wayland globals and the window policy hooks (ADR-0003).
//!
//! Backend-independent: the headless (`crate::headless`), nested (`crate::nested`) and DRM/KMS
//! (`crate::drm`) backends drive the same state (COMP-001). What an output shows is its
//! [`State::scene`], which a backend with a renderer draws.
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
//!
//! Outputs (COMP-002, COMP-015): the backend adds and removes monitors ([`State::add_output`],
//! [`State::remove_output`]); the [`arrangement`] places them in one desktop. The pointer crosses
//! where outputs meet and stops at outer edges. Each output has its own usable area, layer
//! surfaces and scale; a window is told the scale of the output it is mostly on. When outputs
//! change, windows follow their output, and a window left outside every output is brought onto
//! the one it overlaps most.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::backend::renderer::utils::{RendererSurfaceStateUserData, on_commit_buffer_handler};
use smithay::desktop::utils::send_frames_surface_tree;
use smithay::desktop::{
    LayerSurface, PopupKind, PopupManager, Space, Window, WindowSurfaceType, layer_map_for_output,
};
use smithay::input::keyboard::{
    FilterResult, KeyboardHandle, Keycode, Keysym, LedState, XkbConfig,
};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, CursorImageSurfaceData, MotionEvent,
    PointerHandle,
};
use smithay::input::touch::{DownEvent, MotionEvent as TouchMotion, TouchHandle, UpEvent};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{
    ClientData, ClientId, DisconnectReason, GlobalId,
};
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
    send_surface_state, with_states, with_surface_tree_upward,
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
    Anchor, ExclusiveZone, KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface,
    LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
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
    delegate_cursor_shape, delegate_data_device, delegate_fractional_scale,
    delegate_input_method_manager, delegate_layer_shell, delegate_output,
    delegate_primary_selection, delegate_seat, delegate_text_input_manager,
    delegate_viewporter, delegate_xdg_activation, delegate_xdg_decoration, delegate_xdg_shell,
};
use stormdesk_proto::PANEL_NAMESPACE;
use stormdesk_proto::ipc::{
    After, CompositorToShell, HotCornerAction, Pointing, ShellToCompositor, ShellWindow, WindowId,
};
use stormdesk_theme::Variant;
use tracing::{debug, info, warn};

use crate::arrangement::{
    self, Arrangement, Monitor, MonitorMode, MonitorName, Override, Rotation, Screens, ScreensFor,
    Source,
};
use crate::backend::shm::{ShmImage, copy_buffer};
use crate::decoration::{self, Look, Painter, Part, Sign, SignPainter, TITLE_BAR};
use crate::output_management::{HeadState, OutputManagementState};
pub use crate::policy::Edges;
use crate::policy::{self, Rect};
use crate::scene::{Animated, SceneItem, popup_place};
use smithay::reexports::wayland_server::protocol::wl_shm::Format;

/// Linux input event codes (`linux/input-event-codes.h`) the compositor acts on.
pub mod codes {
    /// The left mouse button.
    pub const BTN_LEFT: u32 = 0x110;
    /// The right mouse button.
    pub const BTN_RIGHT: u32 = 0x111;
    /// The left Super key.
    pub const KEY_LEFTMETA: u32 = 125;
    pub const KEY_LEFTCTRL: u32 = 29;
    pub const KEY_RIGHTCTRL: u32 = 97;
    /// The right Super key.
    pub const KEY_RIGHTMETA: u32 = 126;
    pub const KEY_LEFTALT: u32 = 56;
    pub const KEY_P: u32 = 25;
    pub const KEY_ESC: u32 = 1;
    pub const KEY_ENTER: u32 = 28;
    pub const KEY_LEFT: u32 = 105;
    pub const KEY_RIGHT: u32 = 106;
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
    /// Window geometry in global logical coordinates, the title bar included where the
    /// compositor draws one. For a minimized window, where it was.
    pub geometry: Rect,
    /// Whether the compositor draws its title bar (COMP-003).
    pub decorated: bool,
    /// Whether it has keyboard focus (and is shown as active).
    pub focused: bool,
    /// Whether it is maximized (COMP-007).
    pub maximized: bool,
    /// The size of the buffer it last committed, in pixels, and the size the surface shows it
    /// at, in logical pixels (they differ at a scale other than 1).
    pub buffer_pixels: Option<(i32, i32)>,
    pub surface_size: Option<(i32, i32)>,
    /// The output it is mostly on, by name; for a minimized window, the one it was on.
    pub output: Option<String>,
}

/// An output as arranged (COMP-002, COMP-015).
#[derive(Debug, Clone, PartialEq)]
pub struct OutputInfo {
    /// Its connector, e.g. `DP-1`.
    pub name: String,
    /// The monitor's make, model and serial.
    pub identity: String,
    /// Its area in the desktop, in logical pixels.
    pub geometry: Rect,
    /// Its mode, in physical pixels.
    pub mode: (i32, i32),
    /// Its mode's refresh rate, in millihertz.
    pub refresh: i32,
    pub scale: f64,
    /// How the picture is turned on it (COMP-029).
    pub rotation: Rotation,
    pub primary: bool,
    /// Its area minus the exclusive zones of its layer surfaces (COMP-010).
    pub usable: Rect,
}

/// One connected output.
struct OutputSlot {
    output: Output,
    monitor: Monitor,
    global: GlobalId,
    primary: bool,
}

/// How long the outputs say how the monitors are used (COMP-027).
const SIGN: Duration = Duration::from_secs(2);

/// How long the ring is around the pointer (COMP-028).
const RING: Duration = Duration::from_secs(1);

/// How long the global of an output that went can still be bound.
const GONE_OUTPUT: Duration = Duration::from_secs(30);

/// Marks a layer surface whose client named no output: the compositor keeps it on the primary.
struct ChosenOutput;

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
    /// COMP-007: while maximized, the usable area it was last fitted to.
    fitted: Option<Rect>,
    /// COMP-023: while fullscreen, the frame to restore.
    fullscreen: Option<Rect>,
    /// The client asked to be fullscreen before it mapped.
    fullscreen_on_map: bool,
    /// COMP-003: the part of its title bar under the pointer.
    hovered: Option<Part>,
    /// WLIST-006: it asked to be activated without a good token and has not had focus since.
    urgent: bool,
}

/// A press on a title bar the compositor draws, until its release (COMP-003).
#[derive(Debug)]
struct TitlePress {
    window: Window,
    part: Part,
    button: u32,
    /// Where the pointer was pressed; a drag from the title starts once it moves away.
    origin: (f64, f64),
}

/// SESS-004: how long windows have to close before the user is told which are still open.
pub const LOGOUT_GRACE: Duration = Duration::from_secs(10);

/// SESS-004.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Logout {
    No,
    /// The windows were asked to close at this time.
    Asked(Instant),
    /// The user was told which are still open.
    Told,
    /// The session is over.
    Done,
}

/// How far the pointer moves with the button down before a press on the title becomes a move.
const DRAG_START: f64 = 4.0;
/// The longest gap, in ms, between two clicks on a title that maximize or restore its window.
const DOUBLE_CLICK_MS: u32 = 400;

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

/// The height of the title bar the compositor draws above `w`: [`TITLE_BAR`] when the window
/// left its frame to the compositor (COMP-003) and is not fullscreen, else none.
fn title_height(w: &Window) -> i32 {
    if with_wm(w, |d| d.fullscreen.is_some()) {
        return 0;
    }
    let server_side = w
        .toplevel()
        .is_some_and(|t| t.current_state().decoration_mode == Some(DecorationMode::ServerSide));
    if server_side { TITLE_BAR } else { 0 }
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
    /// PANEL-009: Super+Alt+P gives the panel the keyboard.
    FocusPanel,
    /// COMP-027: Super+P uses the monitors in the next way.
    NextScreens,
    /// COMP-021: Ctrl+Alt+F1 to F12 go to that virtual terminal.
    SwitchVt(i32),
}

/// A layer-shell surface as the compositor arranged it.
#[derive(Debug, Clone)]
pub struct LayerInfo {
    pub namespace: String,
    pub layer: Layer,
    pub anchor: Edges,
    /// The exclusive zone the client asked for, in logical px; 0 when it asked for none.
    pub exclusive_zone: i32,
    /// Geometry in global logical px.
    pub geometry: Rect,
    /// The content of the last committed shm buffer, if any.
    pub buffer: Option<ShmImage>,
    /// The output it is on, by name.
    pub output: String,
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
pub(crate) type Size = (i32, i32);

/// A surface's buffer size in pixels and its size on screen in logical pixels.
/// Draw `src` (`src_size` pixels, premultiplied ARGB) onto `canvas` at `at`, clipped.
fn blit(canvas: &mut [u32], size: (i32, i32), src: &[u32], src_size: (i32, i32), at: (i32, i32)) {
    for y in 0..src_size.1 {
        let cy = at.1 + y;
        if cy < 0 || cy >= size.1 {
            continue;
        }
        for x in 0..src_size.0 {
            let cx = at.0 + x;
            if cx < 0 || cx >= size.0 {
                continue;
            }
            let (Ok(si), Ok(ci)) = (
                usize::try_from(y * src_size.0 + x),
                usize::try_from(cy * size.0 + cx),
            ) else {
                continue;
            };
            if let (Some(&s), Some(d)) = (src.get(si), canvas.get_mut(ci)) {
                *d = over(s, *d);
            }
        }
    }
}

/// Whether the pointer moved far enough from `origin` to start a drag.
fn moved_from(origin: (f64, f64), p: (f64, f64)) -> bool {
    (p.0 - origin.0).abs() > DRAG_START || (p.1 - origin.1).abs() > DRAG_START
}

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

/// The virtual terminal a key asks for: the keyboard map gives Ctrl+Alt+F1 to F12 their own
/// symbols.
fn vt_of(sym: Keysym) -> Option<i32> {
    let n = sym.raw().checked_sub(Keysym::XF86_Switch_VT_1.raw())?;
    (n < 12).then(|| i32::try_from(n + 1).ok()).flatten()
}

/// A surface at `at` with its subsurfaces, and its popups in front of it. `content` is where the
/// surface's window geometry starts, which popups are placed from.
fn push_tree(
    items: &mut Vec<SceneItem>,
    surface: &WlSurface,
    at: Point<i32, Logical>,
    content: Point<i32, Logical>,
) {
    for (popup, offset) in PopupManager::popups_for_surface(surface) {
        items.push(SceneItem::Surface {
            surface: popup.wl_surface().clone(),
            at: at + content + offset - popup.geometry().loc,
            cursor: false,
        });
    }
    items.push(SceneItem::Surface {
        surface: surface.clone(),
        at,
        cursor: false,
    });
}

fn to_rect(r: smithay::utils::Rectangle<i32, smithay::utils::Logical>) -> Rect {
    Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h)
}

/// Saves how a set of monitors is used (COMP-027).
pub type SaveScreens = Box<dyn Fn(&ScreensFor) + Send>;

/// The compositor's state: Wayland globals, the window space and the outputs.
pub struct State {
    pub display_handle: DisplayHandle,
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    /// xdg-decoration: windows leave their frame to the compositor by default (COMP-003).
    pub xdg_decoration_state: XdgDecorationState,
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
    /// The input method's popups (candidate lists), placed by its text field.
    ime_popups: Vec<ImePopup>,
    /// Clients' xdg popups (menus, tooltips), kept with the surface they belong to.
    popups: PopupManager,
    /// The picture a client drags along with the pointer.
    drag_icon: Option<WlSurface>,
    /// The virtual terminal the user asked to go to (COMP-021).
    vt_request: Option<i32>,
    /// The keyboard lights to show, when they changed.
    leds: Option<LedState>,
    /// The one seat, with a pointer and a keyboard the backend feeds.
    pub seat: Seat<State>,
    pointer: PointerHandle<State>,
    keyboard: KeyboardHandle<State>,
    pub space: Space<Window>,
    /// Toplevels that exist but have not committed a buffer yet, so are not placed.
    pub unmapped: Vec<Window>,
    /// Minimized toplevels (COMP-008), oldest first: out of the space until activated.
    minimized: Vec<Window>,
    /// The connected outputs, in the order the backend found them (COMP-002).
    outputs: Vec<OutputSlot>,
    /// The connected monitors that are no outputs now (COMP-027).
    idle: Vec<Monitor>,
    /// The connectors of all of them, in the order the backend found them.
    connectors: Vec<String>,
    screens: Screens,
    /// How sets of monitors are used, as the user's and the administrator's files have it.
    saved_screens: (Vec<ScreensFor>, Vec<ScreensFor>),
    /// Saves what the user chose with the keyboard, where there is a file for it.
    save_screens: Option<SaveScreens>,
    /// The globals of outputs that went, and when: no longer offered, but a client that has not
    /// heard yet may still bind one (#88).
    gone_outputs: Vec<(Instant, GlobalId)>,
    /// The user's saved arrangements and the administrator's defaults (COMP-015).
    arrangements: (Vec<Arrangement>, Vec<Arrangement>),
    /// Scales and modes set on top of the arrangement, until the connected monitors change.
    overrides: Vec<(String, Override)>,
    /// An arrangement a client applied through output management (SET-006): ahead of the
    /// user's saved ones until those are set again.
    applied: Option<Arrangement>,
    output_management: OutputManagementState,
    arrangement_source: Source,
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
    /// A press on a title bar, until its release (COMP-003).
    title_press: Option<TitlePress>,
    /// The window and time of the last click on a title, for double-clicks.
    last_title_click: Option<(u64, u32)>,
    /// Draws the title bars, made on first use; `None` inside once it could not be made.
    painter: RefCell<Option<Option<Painter>>>,
    /// What the outputs say for a moment, and until when (COMP-027).
    sign: Option<(&'static str, Instant)>,
    sign_painter: RefCell<Option<Option<SignPainter>>>,
    /// The colour scheme, as the shell said (COMP-024).
    dark: bool,
    /// COMP-013: nothing fades.
    reduce_motion: bool,
    /// The pointer's size the user chose, in logical pixels (THEME-011).
    cursor_size: Option<u32>,
    /// COMP-026: how mice and touchpads behave, as the shell says.
    pointing: Pointing,
    /// THEME-012: how large the text of title bars is, in hundredths of the usual.
    text_size: u16,
    /// THEME-007.
    high_contrast: bool,
    /// THEME-013.
    font: String,
    /// Nothing fades, whatever the shell says.
    still: bool,
    /// Activation tokens handed out for a recent input event (COMP-005); a request with any
    /// other token marks its window urgent instead (WLIST-006).
    good_tokens: HashSet<XdgActivationToken>,
    /// Messages for the shell, besides the window list's feed.
    to_shell: Vec<CompositorToShell>,
    /// Super is down, and nothing else was pressed since (MENU-001).
    super_alone: bool,
    /// Ctrl is down, and nothing else happened since (COMP-028).
    ctrl_alone: bool,
    /// Until when a ring is around the pointer.
    ring: Option<Instant>,
    logout: Logout,
    /// What the machine does after it (SESS-005).
    after: After,
    /// While a layer surface has the keyboard (the panel, PANEL-009, or a menu that takes it),
    /// the window to give it back to.
    layer_focus_return: Option<Option<Window>>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field(
                "outputs",
                &self
                    .outputs
                    .iter()
                    .map(|o| o.output.name())
                    .collect::<Vec<_>>(),
            )
            .field("windows", &self.space.elements().count())
            .field("unmapped", &self.unmapped.len())
            .finish_non_exhaustive()
    }
}

impl State {
    /// Create the globals on `dh` and one output, `headless-1`, of `size` physical pixels at
    /// scale 1.
    pub fn new(dh: &DisplayHandle, size: (i32, i32)) -> Result<Self, StateError> {
        let mut state = Self::without_outputs(dh)?;
        state.add_output(Monitor {
            connector: "headless-1".into(),
            make: "stormdesk".into(),
            model: "headless".into(),
            serial: String::new(),
            modes: vec![size.into()],
            scale: 1.0,
        });
        Ok(state)
    }

    /// Create the globals on `dh` and no output: the backend adds the monitors it finds.
    pub fn without_outputs(dh: &DisplayHandle) -> Result<Self, StateError> {
        let compositor_state = CompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(dh);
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

        Ok(Self {
            display_handle: dh.clone(),
            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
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
            popups: PopupManager::default(),
            drag_icon: None,
            vt_request: None,
            leds: None,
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
            space: Space::default(),
            unmapped: Vec::new(),
            minimized: Vec::new(),
            outputs: Vec::new(),
            gone_outputs: Vec::new(),
            arrangements: (Vec::new(), Vec::new()),
            overrides: Vec::new(),
            applied: None,
            output_management: OutputManagementState::new(dh),
            arrangement_source: Source::SideBySide,
            idle: Vec::new(),
            connectors: Vec::new(),
            screens: Screens::Extend,
            saved_screens: (Vec::new(), Vec::new()),
            save_screens: None,
            next_window_id: 1,
            buttons: Vec::new(),
            last_press: None,
            last_input: None,
            last_time: 0,
            grab: None,
            title_press: None,
            last_title_click: None,
            painter: RefCell::new(None),
            sign: None,
            sign_painter: RefCell::new(None),
            dark: false,
            reduce_motion: false,
            cursor_size: None,
            pointing: Pointing::default(),
            text_size: 100,
            high_contrast: false,
            font: String::new(),
            still: false,
            good_tokens: HashSet::new(),
            to_shell: Vec::new(),
            super_alone: false,
            ctrl_alone: false,
            ring: None,
            logout: Logout::No,
            after: After::LogIn,
            layer_focus_return: None,
        })
    }

    /// The primary output's area minus the exclusive zones of its layer surfaces (COMP-010).
    pub fn usable_area(&self) -> Rect {
        self.primary_output()
            .map_or(Rect::new(0, 0, 0, 0), |o| self.usable_of(&o))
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
        let output = self.output_of_rect(geometry).map(|o| o.name());
        WindowInfo {
            id,
            app_id,
            title,
            geometry,
            focused,
            maximized,
            buffer_pixels,
            surface_size,
            output,
            decorated: title_height(w) > 0,
        }
    }

    /// A mapped window's geometry in global logical coordinates: its frame, the title bar the
    /// compositor draws above it included (COMP-003). Window policy places frames.
    fn window_rect(&self, w: &Window) -> Option<Rect> {
        let r = self.space.element_geometry(w).map(to_rect)?;
        let th = title_height(w);
        Some(Rect::new(r.x, r.y - th, r.w, r.h + th))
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

    /// Move a mapped window so its frame starts at `loc`. It goes on top of the stack.
    fn place_at(&mut self, window: &Window, loc: (i32, i32)) {
        let th = title_height(window);
        self.space
            .map_element(window.clone(), (loc.0, loc.1 + th), false);
    }

    /// COMP-005: give `window` keyboard focus, show it active and raise it to the top.
    fn focus_window(&mut self, window: &Window, serial: Serial) {
        // WLIST-006: focus ends a request for attention; a window taking focus ends a layer
        // surface's hold on the keyboard.
        with_wm(window, |d| d.urgent = false);
        self.layer_focus_return = None;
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

    /// COMP-008 for the window list: minimize window `id`. Returns whether there was such a
    /// mapped window.
    pub fn minimize_window(&mut self, id: u64) -> bool {
        let Some(window) = self
            .space
            .elements()
            .find(|w| with_wm(w, |d| d.id) == id)
            .cloned()
        else {
            return false;
        };
        self.minimize(&window);
        true
    }

    /// WLIST-005: ask window `id` to close; the client decides. Returns whether there was such a
    /// window.
    pub fn close_window(&mut self, id: u64) -> bool {
        match self.window_by_id(id).and_then(|w| w.toplevel().cloned()) {
            Some(t) => {
                t.send_close();
                true
            }
            None => false,
        }
    }

    /// Whether window `id` asked for attention and has not had focus since (WLIST-006).
    pub fn urgent(&self, id: u64) -> bool {
        self.window_by_id(id)
            .is_some_and(|w| with_wm(&w, |d| d.urgent))
    }

    /// What the shell's window list shows (ADR-0006): every toplevel, shown or minimized, in the
    /// order they opened, and the focused one. While a layer surface has the keyboard (the
    /// panel, PANEL-009), the window that gets it back counts as focused.
    pub fn shell_windows(&self) -> CompositorToShell {
        let focused = self.focused_window();
        let mut windows: Vec<(u64, ShellWindow)> = self
            .space
            .elements()
            .map(|w| (w, false))
            .chain(self.minimized.iter().map(|w| (w, true)))
            .map(|(w, minimized)| {
                let info = self.info(w, Rect::new(0, 0, 0, 0), false);
                let urgent = with_wm(w, |d| d.urgent);
                (
                    info.id,
                    ShellWindow {
                        id: WindowId(info.id),
                        app_id: info.app_id.unwrap_or_default(),
                        title: info.title.unwrap_or_default(),
                        minimized,
                        urgent,
                    },
                )
            })
            .collect();
        windows.sort_by_key(|(id, _)| *id);
        let focused = focused
            .or_else(|| self.layer_focus_return.clone().flatten())
            .filter(|w| self.space.elements().any(|e| e == w))
            .map(|w| WindowId(with_wm(&w, |d| d.id)));
        CompositorToShell::Windows {
            windows: windows.into_iter().map(|(_, w)| w).collect(),
            focused,
        }
    }

    /// Carry out a request from the shell (ADR-0006). Returns whether this compositor handles
    /// that request.
    pub fn shell_request(&mut self, msg: &ShellToCompositor) -> bool {
        match msg {
            &ShellToCompositor::ActivateWindow { window } => {
                self.activate(window.0);
            }
            &ShellToCompositor::MinimizeWindow { window } => {
                self.minimize_window(window.0);
            }
            &ShellToCompositor::CloseWindow { window } => {
                self.close_window(window.0);
            }
            ShellToCompositor::RequestLaunchToken => {
                let token = self.launch_token();
                self.to_shell.push(CompositorToShell::LaunchToken { token });
            }
            &ShellToCompositor::LogOut { force: true, after } => {
                self.after = after;
                self.logout = Logout::Done;
            }
            &ShellToCompositor::LogOut {
                force: false,
                after,
            } => {
                self.after = after;
                self.logout = Logout::Asked(Instant::now());
                for w in self.space.elements().chain(self.minimized.iter()) {
                    if let Some(t) = w.toplevel() {
                        t.send_close();
                    }
                }
            }
            ShellToCompositor::CancelLogOut => {
                if self.logout != Logout::Done {
                    self.logout = Logout::No;
                }
            }
            ShellToCompositor::SetKeyboardLayout { layout } => {
                let keyboard = self.keyboard.clone();
                let config = XkbConfig {
                    layout,
                    ..XkbConfig::default()
                };
                if let Err(e) = keyboard.set_xkb_config(self, config) {
                    warn!(%e, layout, "no such keyboard layout");
                }
            }
            &ShellToCompositor::SetColorScheme { dark } => self.dark = dark,
            &ShellToCompositor::SetHighContrast { on } => self.high_contrast = on,
            ShellToCompositor::SetFont { family } => self.font.clone_from(family),
            &ShellToCompositor::SetReduceMotion { on } => self.reduce_motion = on,
            &ShellToCompositor::SetCursorSize { size } => {
                self.cursor_size = Some(u32::from(size)).filter(|s| CURSOR_SIZES.contains(s));
            }
            &ShellToCompositor::SetPointing(pointing) => self.pointing = pointing,
            // A title has to fit in its bar.
            &ShellToCompositor::SetTextSize { percent } => self.text_size = percent.clamp(50, 150),
            &ShellToCompositor::SwitchTerminal { terminal } => {
                self.vt_request = Some(i32::from(terminal));
            }
            _ => return false,
        }
        true
    }

    /// COMP-005: a good token for a program the user is starting from the shell.
    fn launch_token(&mut self) -> String {
        let (token, _) = self.xdg_activation_state.create_external_token(None);
        let token = token.clone();
        self.good_tokens.insert(token.clone());
        token.into()
    }

    /// What the shell is to hear besides the window list's feed.
    pub fn take_to_shell(&mut self) -> Vec<CompositorToShell> {
        std::mem::take(&mut self.to_shell)
    }

    /// SESS-004: see how far logging out has come at `now`.
    pub fn check_logout(&mut self, now: Instant) {
        let (Logout::Asked(_) | Logout::Told) = self.logout else {
            return;
        };
        let open: Vec<WindowId> = self
            .space
            .elements()
            .chain(self.minimized.iter())
            .map(|w| WindowId(with_wm(w, |d| d.id)))
            .collect();
        if open.is_empty() {
            self.logout = Logout::Done;
        } else if let Logout::Asked(at) = self.logout
            && now.saturating_duration_since(at) >= LOGOUT_GRACE
        {
            self.logout = Logout::Told;
            self.to_shell
                .push(CompositorToShell::LogOutBlocked { windows: open });
        }
    }

    /// The shell ended, and with it the list of windows that block logging out: the user stays.
    /// The next one says anew when the colour scheme is dark.
    pub fn shell_ended(&mut self) {
        self.dark = false;
        self.reduce_motion = false;
        self.cursor_size = None;
        self.pointing = Pointing::default();
        self.text_size = 100;
        self.high_contrast = false;
        self.font.clear();
        if self.logout == Logout::Told {
            self.logout = Logout::No;
        }
    }

    /// Whether the user has logged out: the compositor is to end (SESS-004).
    pub fn logged_out(&self) -> bool {
        self.logout == Logout::Done
    }

    /// What the machine does once the user has logged out (SESS-005).
    pub fn after(&self) -> After {
        if self.logged_out() {
            self.after
        } else {
            After::LogIn
        }
    }

    /// The namespace of the layer surface with keyboard focus, if one has it (PANEL-009).
    pub fn keyboard_layer(&self) -> Option<String> {
        let focus = self.keyboard.current_focus()?;
        self.outputs.iter().find_map(|slot| {
            layer_map_for_output(&slot.output)
                .layer_for_surface(&focus, WindowSurfaceType::TOPLEVEL)
                .map(|l| l.namespace().to_string())
        })
    }

    /// PANEL-009: give the keyboard to the panel on the output under the pointer (or the
    /// primary), if its surface takes keyboard focus.
    fn focus_panel(&mut self) {
        let Some(output) = self
            .output_at(self.pointer_location())
            .or_else(|| self.primary_output())
        else {
            return;
        };
        let panel = layer_map_for_output(&output)
            .layers()
            .find(|l| {
                l.namespace() == PANEL_NAMESPACE
                    && l.cached_state().keyboard_interactivity != KeyboardInteractivity::None
            })
            .map(|l| l.wl_surface().clone());
        if let Some(surface) = panel {
            self.focus_layer(surface);
        }
    }

    /// Give the keyboard to a layer surface, remembering the window to give it back to.
    fn focus_layer(&mut self, surface: WlSurface) {
        if self.keyboard.current_focus().as_ref() == Some(&surface) {
            return;
        }
        if self.layer_focus_return.is_none() {
            self.layer_focus_return = Some(self.focused_window());
        }
        for w in self.space.elements() {
            w.set_activated(false);
        }
        self.send_activation_states();
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
    }

    /// A layer surface let go of the keyboard: the window it took it from gets it back, if that
    /// window is still shown.
    fn return_layer_focus(&mut self) {
        let Some(prev) = self.layer_focus_return.take() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        match prev.filter(|w| self.space.elements().any(|e| e == w)) {
            Some(w) => self.focus_window(&w, serial),
            None => {
                let keyboard = self.keyboard.clone();
                keyboard.set_focus(self, None, serial);
            }
        }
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
        let usable = self.usable_area();
        let loc = at.map_or((usable.x, usable.y), |r| (r.x, r.y));
        self.place_at(&window, loc);
        // Outputs may have changed while it was hidden.
        self.rescue(&window);
    }

    /// COMP-007: fill the usable area, remembering the geometry to restore.
    fn maximize(&mut self, window: &Window) {
        if with_wm(window, |d| d.fullscreen.is_some()) {
            return;
        }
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
        let usable = self
            .output_of_rect(current)
            .map_or_else(|| self.usable_area(), |o| self.usable_of(&o));
        with_wm(window, |d| d.fitted = Some(usable));
        let th = title_height(window);
        toplevel.with_pending_state(|s| {
            s.states.set(xdg_toplevel::State::Maximized);
            // Without an output there is no area to fill yet.
            s.size = (usable.h > th).then(|| (usable.w, usable.h - th).into());
        });
        toplevel.send_pending_configure();
        self.place_at(window, (usable.x, usable.y));
    }

    /// COMP-023: fill the output (`on`, else the one the window is on), above the panel.
    fn fullscreen(&mut self, window: &Window, on: Option<Output>) {
        let (Some(current), Some(toplevel)) = (self.window_rect(window), window.toplevel()) else {
            return;
        };
        // Without an output it is fullscreen all the same, and gets its size when one comes.
        let area = on
            .or_else(|| self.output_of_rect(current))
            .and_then(|o| self.space.output_geometry(&o));
        with_wm(window, |d| {
            d.fullscreen.get_or_insert(current);
            d.resize = None;
        });
        if self.grab.as_ref().is_some_and(|g| &g.window == window) {
            self.grab = None;
        }
        toplevel.with_pending_state(|s| {
            s.states.set(xdg_toplevel::State::Fullscreen);
            s.states.unset(xdg_toplevel::State::Resizing);
            s.size = area.map(|a| a.size);
        });
        toplevel.send_pending_configure();
        if let Some(area) = area {
            self.place_at(window, (area.loc.x, area.loc.y));
        }
    }

    /// COMP-023: back to the frame it had, maximized if it was.
    fn unfullscreen(&mut self, window: &Window) {
        let Some(rect) = with_wm(window, |d| {
            d.fitted = None;
            d.fullscreen.take()
        }) else {
            return;
        };
        let th = title_height(window);
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| {
                s.states.unset(xdg_toplevel::State::Fullscreen);
                s.size = Some((rect.w, rect.h - th).into());
            });
            toplevel.send_pending_configure();
        }
        self.place_at(window, (rect.x, rect.y));
        self.refit_maximized();
    }

    /// Fullscreen windows fill their output again when it changed.
    fn refit_fullscreen(&mut self) {
        let windows: Vec<Window> = self
            .space
            .elements()
            .filter(|w| with_wm(w, |d| d.fullscreen.is_some()))
            .cloned()
            .collect();
        for w in windows {
            self.fullscreen(&w, None);
        }
    }

    /// COMP-023: a window that has not mapped yet is to be fullscreen, or not after all. It hears
    /// the output's size at once, so its first picture fits.
    fn fullscreen_when_mapped(&mut self, surface: &ToplevelSurface, full: bool) {
        if let Some(w) = self
            .unmapped
            .iter()
            .find(|w| w.toplevel().is_some_and(|t| t == surface))
        {
            with_wm(w, |d| d.fullscreen_on_map = full);
        }
        let size = self
            .output_at(self.pointer_location())
            .and_then(|o| self.space.output_geometry(&o))
            .map(|g| g.size);
        surface.with_pending_state(|s| {
            if full {
                s.states.set(xdg_toplevel::State::Fullscreen);
                s.size = size;
            } else {
                s.states.unset(xdg_toplevel::State::Fullscreen);
                s.size = None;
            }
        });
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    /// COMP-023: whether the top window on `output` is fullscreen, so that nothing but overlay
    /// layer surfaces shows above it.
    fn is_covered(&self, output: &Output) -> bool {
        let top = self.space.elements().rev().find(|w| {
            self.window_rect(w)
                .and_then(|r| self.output_of_rect(r))
                .is_some_and(|o| &o == output)
        });
        top.is_some_and(|w| with_wm(w, |d| d.fullscreen.is_some()))
    }

    /// COMP-007: go back to the geometry the window had before it was maximized.
    fn unmaximize(&mut self, window: &Window) {
        if with_wm(window, |d| d.fullscreen.is_some()) {
            return;
        }
        let Some(restore) = with_wm(window, |d| d.restore.take()) else {
            return;
        };
        self.unmaximize_to(window, restore);
    }

    fn unmaximize_to(&mut self, window: &Window, rect: Rect) {
        with_wm(window, |d| d.fitted = None);
        let th = title_height(window);
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| {
                s.states.unset(xdg_toplevel::State::Maximized);
                s.size = Some((rect.w, rect.h - th).into());
            });
            toplevel.send_pending_configure();
        }
        if self.window_rect(window).is_some() {
            self.place_at(window, (rect.x, rect.y));
        }
    }

    /// COMP-010: keep maximized windows filling the usable area of their output when exclusive
    /// zones or outputs change.
    fn refit_maximized(&mut self) {
        let maximized: Vec<Window> = self
            .space
            .elements()
            .filter(|w| with_wm(w, |d| d.restore.is_some() && d.fullscreen.is_none()))
            .cloned()
            .collect();
        for w in maximized {
            let Some(rect) = self.window_rect(&w) else {
                continue;
            };
            let Some(output) = self.output_of_rect(rect) else {
                continue;
            };
            let usable = self.usable_of(&output);
            if with_wm(&w, |d| d.fitted) == Some(usable) {
                continue;
            }
            with_wm(&w, |d| d.fitted = Some(usable));
            let th = title_height(&w);
            if let Some(t) = w.toplevel() {
                t.with_pending_state(|s| s.size = Some((usable.w, usable.h - th).into()));
                t.send_pending_configure();
            }
            self.place_at(&w, (usable.x, usable.y));
        }
    }

    /// The surface under `p` (global logical px) and where its origin is: overlay and top layer
    /// surfaces, then windows top to bottom, then bottom and background layer surfaces.
    fn surface_under(&self, p: (f64, f64)) -> Option<(WlSurface, Point<f64, Logical>)> {
        let point: Point<f64, Logical> = p.into();
        let output = self.output_at(p);
        let at = output
            .as_ref()
            .and_then(|o| self.space.output_geometry(o))
            .map_or((0, 0).into(), |g| g.loc);
        let map = output.as_ref().map(layer_map_for_output);
        let local = point - at.to_f64();
        let layer_hit = |layer: Layer| {
            let map = map.as_ref()?;
            let l = map.layer_under(layer, local)?;
            let origin = map.layer_geometry(l)?.loc + at;
            let (surface, loc) =
                l.surface_under(point - origin.to_f64(), WindowSurfaceType::ALL)?;
            Some((surface, (origin + loc).to_f64()))
        };
        let covered = output.as_ref().is_some_and(|o| self.is_covered(o));
        let top = || (!covered).then(|| layer_hit(Layer::Top)).flatten();
        if let Some(hit) = layer_hit(Layer::Overlay).or_else(top) {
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
        let Some(output) = self.output_at(p) else {
            return false;
        };
        let at = self
            .space
            .output_geometry(&output)
            .map_or((0, 0).into(), |g| g.loc);
        let local = Point::<f64, Logical>::from(p) - at.to_f64();
        let map = layer_map_for_output(&output);
        map.layer_under(Layer::Overlay, local).is_some()
            || (!self.is_covered(&output) && map.layer_under(Layer::Top, local).is_some())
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

    /// Where the pointer is, in global logical px.
    pub fn pointer_position(&self) -> (f64, f64) {
        self.pointer_location()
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
        // COMP-015: across shared edges, but no further than the outer ones.
        let from = Some(self.pointer_location());
        let p = arrangement::clamp_point(&self.output_rects(), from, p).unwrap_or(p);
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
        // COMP-003: a press on a title becomes a move once the pointer leaves where it was.
        if let Some(press) = self
            .title_press
            .take_if(|t| t.part == Part::Title && moved_from(t.origin, p))
            && let Some(start) = self.window_rect(&press.window)
        {
            self.pointer_moved_to(press.origin);
            self.start_grab(press.window, press.button, GrabKind::Move { start }, false);
            return self.pointer_motion(p, time);
        }
        self.update_title_hover(p);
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

    /// Put the pointer at `p` without telling clients, for a grab that starts where a press was.
    fn pointer_moved_to(&mut self, p: (f64, f64)) {
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: p.into(),
                serial: SERIAL_COUNTER.next_serial(),
                time: self.last_time,
            },
        );
    }

    /// COMP-003: what the press on a title bar does once released: a button acts if the pointer
    /// is still on it; two clicks on the title close together maximize or restore the window.
    fn title_released(&mut self, press: TitlePress, time: u32) {
        let p = self.pointer_location();
        let Some(rect) = self.window_rect(&press.window) else {
            return;
        };
        if decoration::part_at(rect, p) != Some(press.part) {
            return;
        }
        let id = with_wm(&press.window, |d| d.id);
        match press.part {
            Part::Title => {
                let double = self
                    .last_title_click
                    .is_some_and(|(w, t)| w == id && time.wrapping_sub(t) <= DOUBLE_CLICK_MS);
                if double {
                    self.last_title_click = None;
                    self.toggle_maximized(&press.window);
                } else {
                    self.last_title_click = Some((id, time));
                }
            }
            Part::Minimize => self.minimize(&press.window),
            Part::Maximize => self.toggle_maximized(&press.window),
            Part::Close => {
                if let Some(t) = press.window.toplevel() {
                    t.send_close();
                }
            }
        }
        self.refocus_pointer();
    }

    fn toggle_maximized(&mut self, window: &Window) {
        if with_wm(window, |d| d.restore.is_some()) {
            self.unmaximize(window);
        } else {
            self.maximize(window);
        }
    }

    /// Note which title-bar part is under `p`, on the top window there, for drawing it hovered.
    fn update_title_hover(&mut self, p: (f64, f64)) {
        let top = self
            .space
            .elements()
            .rev()
            .find(|w| self.window_rect(w).is_some_and(|r| r.contains(p)))
            .cloned();
        for w in self.space.elements() {
            let part = if Some(w) == top.as_ref() && title_height(w) > 0 {
                self.window_rect(w)
                    .and_then(|r| decoration::part_at(r, p))
                    .filter(|part| *part != Part::Title)
            } else {
                None
            };
            with_wm(w, |d| d.hovered = part);
        }
    }

    fn resize_to(&mut self, window: &Window, start: Rect, edges: Edges, delta: (i32, i32)) {
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        // The client's limits are for its surface; the frame adds the title bar.
        let th = title_height(window);
        let (min, max) = size_limits(toplevel.wl_surface());
        let (min, max) = (
            (min.0, min.1 + th),
            (max.0, if max.1 > 0 { max.1 + th } else { 0 }),
        );
        let target = policy::resize_rect(start, edges, delta, min, max);
        let size = (target.w, target.h - th);
        with_wm(window, |d| {
            d.resize = Some(Resize {
                start,
                edges,
                requested: size,
            });
        });
        toplevel.with_pending_state(|s| s.size = Some(size.into()));
        toplevel.send_pending_configure();
    }

    /// A button changed state at `time` ms: `button` is a Linux input code ([`codes`]).
    pub fn pointer_button(&mut self, button: u32, pressed: bool, time: u32) {
        self.last_time = time;
        self.super_alone = false;
        self.ctrl_alone = false;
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
            if self
                .title_press
                .as_ref()
                .is_some_and(|t| t.button == button)
                && let Some(press) = self.title_press.take()
            {
                self.title_released(press, time);
                return;
            }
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
        // COMP-003: the title bar the compositor draws is the compositor's to act on.
        if border.is_none()
            && !super_held
            && title_height(&window) > 0
            && let Some(part) = decoration::part_at(rect, p)
        {
            if button == codes::BTN_LEFT {
                self.title_press = Some(TitlePress {
                    window,
                    part,
                    button,
                    origin: p,
                });
            }
            return false;
        }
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
        // COMP-023: a fullscreen window stays where it is.
        if with_wm(&window, |d| d.fullscreen.is_some()) {
            return;
        }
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
        // MENU-001: Super pressed and let go with nothing in between.
        let is_super = [codes::KEY_LEFTMETA, codes::KEY_RIGHTMETA].contains(&code);
        let is_ctrl = [codes::KEY_LEFTCTRL, codes::KEY_RIGHTCTRL].contains(&code);
        if pressed {
            self.super_alone = is_super;
            self.ctrl_alone = is_ctrl;
        } else if is_ctrl && std::mem::take(&mut self.ctrl_alone) {
            if self.pointing.find_with_ctrl {
                self.ring = Some(Instant::now() + RING);
            }
        } else if is_super && std::mem::take(&mut self.super_alone) {
            self.to_shell.push(CompositorToShell::HotCorner {
                action: HotCornerAction::OpenMenu,
            });
        }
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
                let sym = sym.modified_sym();
                if pressed && let Some(vt) = vt_of(sym) {
                    return FilterResult::Intercept(Some(KeyAction::SwitchVt(vt)));
                }
                if pressed && mods.logo {
                    if mods.alt && (sym == Keysym::p || sym == Keysym::P) {
                        return FilterResult::Intercept(Some(KeyAction::FocusPanel));
                    }
                    if sym == Keysym::p || sym == Keysym::P {
                        return FilterResult::Intercept(Some(KeyAction::NextScreens));
                    }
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
            Some(KeyAction::FocusPanel) => self.focus_panel(),
            Some(KeyAction::NextScreens) => self.next_screens(),
            Some(KeyAction::SwitchVt(vt)) => self.vt_request = Some(vt),
            Some(action) => {
                if let Some(window) = self.focused_window() {
                    match action {
                        KeyAction::Maximize => self.maximize(&window),
                        KeyAction::Restore => self.unmaximize(&window),
                        KeyAction::FocusPanel | KeyAction::NextScreens | KeyAction::SwitchVt(_) => {
                        }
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

    /// The layer surfaces on every output, output by output in the order each layer map holds
    /// them; geometry in global logical px.
    pub fn layers(&self) -> Vec<LayerInfo> {
        self.outputs
            .iter()
            .flat_map(|slot| self.layers_on(&slot.output))
            .collect()
    }

    fn layers_on(&self, output: &Output) -> Vec<LayerInfo> {
        let at = self
            .space
            .output_geometry(output)
            .map_or((0, 0).into(), |g| g.loc);
        let map = layer_map_for_output(output);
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
                    .map(|mut g| {
                        g.loc += at;
                        to_rect(g)
                    })
                    .unwrap_or(Rect::new(0, 0, 0, 0));
                LayerInfo {
                    namespace: l.namespace().to_string(),
                    layer: l.layer(),
                    anchor,
                    exclusive_zone,
                    geometry,
                    buffer: committed_buffer(l.wl_surface()),
                    output: output.name(),
                }
            })
            .collect()
    }

    /// Drop destroyed surfaces from the space and the layer map.
    pub fn refresh(&mut self) {
        self.space.refresh();
        self.unmapped.retain(|w| w.alive());
        self.minimized.retain(|w| w.alive());
        self.popups.cleanup();
        self.ime_popups.retain(|p| p.alive());
        if self.drag_icon.as_ref().is_some_and(|s| !s.alive()) {
            self.drag_icon = None;
        }
        if self.grab.as_ref().is_some_and(|g| !g.window.alive()) {
            self.grab = None;
        }
        for slot in &self.outputs {
            layer_map_for_output(&slot.output).cleanup();
        }
        self.refit_maximized();
        self.update_scales();
    }

    /// COMP-004: place a toplevel that has just committed its first buffer.
    fn place_and_map(&mut self, window: Window) {
        let geo = window.geometry();
        // COMP-004: on the output under the pointer.
        let usable = self
            .output_at(self.pointer_location())
            .map_or_else(|| self.usable_area(), |o| self.usable_of(&o));
        let occupied: Vec<Rect> = self
            .space
            .elements()
            .filter_map(|w| self.window_rect(w))
            .collect();
        let th = title_height(&window);
        let spot = policy::place(usable, (geo.size.w, geo.size.h + th), &occupied);
        debug!(?spot, "placing toplevel");
        // The element location is where the window geometry goes (the space offsets the surface
        // by the geometry's own origin, for client-side shadows), below the title bar the
        // compositor draws. A new window goes on top but does not take focus unless it was
        // activated with a good token (COMP-005).
        self.place_at(&window, (spot.x, spot.y));
        // One that is larger than the room there is made to fit, as far as it lets itself.
        shrink_into(&window, (spot.w, spot.h));
        let (maximize, focus) = with_wm(&window, |d| {
            (
                std::mem::take(&mut d.maximize_on_map),
                std::mem::take(&mut d.focus_on_map),
            )
        });
        if maximize {
            self.maximize(&window);
        }
        if with_wm(&window, |d| std::mem::take(&mut d.fullscreen_on_map)) {
            self.fullscreen(&window, None);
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
        let th = title_height(window);
        let rect = policy::anchor_resized(resize.start, resize.edges, (size.w, size.h + th));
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
        let found = self.outputs.iter().find_map(|slot| {
            let mut map = layer_map_for_output(&slot.output);
            let layer = map
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned()?;
            map.arrange();
            Some(layer)
        });
        let Some(layer) = found else {
            return;
        };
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
        // The keyboard: a surface on the top or overlay layer that asks for all of it gets it
        // once it shows (a menu, PANEL-008); one that gives it up hands it back.
        let has_focus = self.keyboard.current_focus().as_ref() == Some(surface);
        match layer.cached_state().keyboard_interactivity {
            KeyboardInteractivity::Exclusive
                if !has_focus
                    && matches!(layer.layer(), Layer::Top | Layer::Overlay)
                    && has_buffer(surface) =>
            {
                self.focus_layer(surface.clone());
            }
            KeyboardInteractivity::None if has_focus => self.return_layer_focus(),
            _ => {}
        }
        // COMP-010-b: a menu that opens under a pointer at rest hears of it, or a click that follows
        // without a movement would go to what was there before.
        let under = self.surface_under(self.pointer_location()).map(|(s, _)| s);
        if self.pointer.current_focus() != under {
            self.refocus_pointer();
        }
    }
}

/// The pointer sizes that can be asked for, in logical pixels.
pub(crate) const CURSOR_SIZES: std::ops::RangeInclusive<u32> = 8..=256;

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
        self.popups.commit(surface);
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

    fn led_state_changed(&mut self, _seat: &Seat<Self>, leds: LedState) {
        self.leds = Some(leds);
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
        icon: Option<WlSurface>,
        _seat: Seat<Self>,
    ) {
        self.drags_started += 1;
        self.drag_choice = DndAction::empty();
        self.drag_icon = icon;
    }

    fn dropped(&mut self, _target: Option<WlSurface>, _validated: bool, _seat: Seat<Self>) {
        self.drag_icon = None;
    }
}

/// The protocol's scale for `scale`: whole numbers as integers, others as fractions.
fn output_scale(scale: f64) -> Scale {
    if scale.fract() == 0.0 && scale >= 1.0 {
        Scale::Integer(scale as i32)
    } else {
        Scale::Fractional(scale)
    }
}

/// Monitors, given by identity and connector, as arrangements name them.
fn names(identities: &[(String, String)]) -> Vec<MonitorName<'_>> {
    identities
        .iter()
        .map(|(identity, connector)| MonitorName {
            identity,
            connector,
        })
        .collect()
}

/// Outputs: hotplug, arrangement, scales (COMP-002, COMP-015; #7).
impl State {
    /// A monitor was connected: it becomes an output, and the outputs are arranged again
    /// (COMP-015), and used as these monitors were the last time (COMP-027). A monitor on a
    /// connector that already has one replaces it.
    pub fn add_output(&mut self, monitor: Monitor) {
        if self.connectors.contains(&monitor.connector) {
            self.remove_output(&monitor.connector);
        }
        self.connectors.push(monitor.connector.clone());
        self.idle.push(monitor);
        self.use_screens(self.remembered_screens());
    }

    /// How the connected monitors are used, as the files have it.
    fn remembered_screens(&self) -> Screens {
        let identities = self.identities();
        let (user, admin) = &self.saved_screens;
        arrangement::screens_for(user.iter().chain(admin), &names(&identities))
    }

    /// The identity and connector of every connected monitor.
    fn identities(&self) -> Vec<(String, String)> {
        self.connectors
            .iter()
            .filter_map(|c| {
                let mut all = self.outputs.iter().map(|o| &o.monitor).chain(&self.idle);
                let monitor = all.find(|m| m.connector == *c)?;
                Some((monitor.identity(), c.clone()))
            })
            .collect()
    }

    /// Super+P: use the monitors in the next way, and remember it for these monitors.
    fn next_screens(&mut self) {
        let next = self.screens.next(&self.connectors);
        if self.connectors.len() > 1 {
            let chosen = ScreensFor::new(&names(&self.identities()), next);
            // Before the clients hear of it: the Displays page reads it then.
            if let Some(save) = &self.save_screens {
                save(&chosen);
            }
            chosen.save(&mut self.saved_screens.0);
        }
        self.use_screens(next);
        let label = match next {
            Screens::Extend if self.connectors.len() < 2 => "Only one screen",
            Screens::Extend => "Extended",
            Screens::Mirror => "Mirrored",
            Screens::External => "External screen only",
            Screens::BuiltIn => "Built-in screen only",
        };
        self.sign = Some((label, Instant::now() + SIGN));
    }

    /// When the next of a sign and the pointer's ring is to go.
    pub(crate) fn sign_ends(&self) -> Option<Instant> {
        self.sign
            .map(|(_, end)| end)
            .into_iter()
            .chain(self.ring)
            .min()
    }

    /// Take the sign and the ring away once their time is over. Whether one was.
    pub(crate) fn end_sign(&mut self, now: Instant) -> bool {
        let sign = self.sign.take_if(|(_, end)| *end <= now).is_some();
        self.ring.take_if(|end| *end <= now).is_some() || sign
    }

    /// How sets of monitors are used, from the user's and the administrator's files. What changed
    /// for the connected ones is done at once.
    pub fn set_saved_screens(&mut self, user: Vec<ScreensFor>, admin: Vec<ScreensFor>) {
        let saved = (user, admin);
        if saved == self.saved_screens {
            return;
        }
        self.saved_screens = saved;
        let now = self.remembered_screens();
        if now != self.screens {
            self.use_screens(now);
        }
    }

    /// Have what the user chooses with the keyboard saved by `save`.
    pub fn save_screens_with(&mut self, save: SaveScreens) {
        self.save_screens = Some(save);
    }

    /// Use the connected monitors like this (COMP-027).
    pub fn use_screens(&mut self, screens: Screens) {
        if self.screens != screens {
            info!(?screens, "monitors used");
        }
        self.screens = screens;
        let used = screens.used(&self.connectors);
        let (come, idle): (Vec<_>, Vec<_>) = std::mem::take(&mut self.idle)
            .into_iter()
            .partition(|m| used.contains(&m.connector));
        self.idle = idle;
        // First those that come, so that windows have somewhere to go.
        if !come.is_empty() {
            for monitor in come {
                self.put_output(monitor);
            }
            let connectors = &self.connectors;
            self.outputs
                .sort_by_key(|o| connectors.iter().position(|c| *c == o.monitor.connector));
            self.overrides.clear();
            self.relayout();
        }
        let go: Vec<Monitor> = self
            .outputs
            .iter()
            .map(|o| o.monitor.clone())
            .filter(|m| !used.contains(&m.connector))
            .collect();
        for monitor in go {
            let connector = monitor.connector.clone();
            self.idle.push(monitor);
            self.take_output(&connector);
        }
        self.tell_heads();
    }

    /// How the connected monitors are used.
    pub fn screens(&self) -> Screens {
        self.screens
    }

    /// Whether a monitor is connected there, used or not.
    pub(crate) fn has_monitor(&self, connector: &str) -> bool {
        self.connectors.iter().any(|c| c == connector)
    }

    /// The output that the monitor on `connector` shows too, and its size in logical pixels: only
    /// for one that mirrors.
    pub fn mirrored_on(&self, connector: &str) -> Option<(String, (i32, i32))> {
        if self.screens != Screens::Mirror || !self.idle.iter().any(|m| m.connector == connector) {
            return None;
        }
        let output = self.primary_output()?;
        let size = self.space.output_geometry(&output)?.size;
        Some((output.name(), (size.w, size.h)))
    }

    /// Make a monitor an output. The outputs are to be arranged after.
    fn put_output(&mut self, monitor: Monitor) {
        let output = Output::new(
            monitor.connector.clone(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: monitor.make.clone(),
                model: monitor.model.clone(),
            },
        );
        for &m in &monitor.modes {
            output.add_mode(mode(m));
        }
        if let Some(&m) = monitor.modes.first() {
            output.set_preferred(mode(m));
        }
        let global = output.create_global::<Self>(&self.display_handle);
        debug!(connector = %monitor.connector, identity = %monitor.identity(), "output added");
        self.outputs.push(OutputSlot {
            output,
            monitor,
            global,
            primary: false,
        });
    }

    /// Remove the globals of outputs that went long enough ago for every client to have heard.
    fn forget_gone_outputs(&mut self) {
        let dh = self.display_handle.clone();
        self.gone_outputs.retain(|(at, global)| {
            let keep = at.elapsed() < GONE_OUTPUT;
            if !keep {
                dh.remove_global::<Self>(global.clone());
            }
            keep
        });
    }

    /// The output a client named; `None` where it is no longer there.
    fn named_output(&self, named: &WlOutput) -> Option<Output> {
        let output = Output::from_resource(named)?;
        self.outputs
            .iter()
            .any(|o| o.output == output)
            .then_some(output)
    }

    /// A monitor was disconnected: the others are used as they were without it, and what was on
    /// this one goes there ([`Self::take_output`]). Returns whether there was such a monitor.
    pub fn remove_output(&mut self, connector: &str) -> bool {
        if !self.has_monitor(connector) {
            return false;
        }
        self.connectors.retain(|c| c != connector);
        self.idle.retain(|m| m.connector != connector);
        // An output that is not among the connectors any more goes, after the others have come.
        self.use_screens(self.remembered_screens());
        self.idle.retain(|m| m.connector != connector);
        true
    }

    /// A monitor is no output any more. Its windows move to the outputs that remain, and the layer
    /// surfaces the compositor placed there go to the primary; those a client put on it are closed.
    fn take_output(&mut self, connector: &str) {
        let Some(i) = self
            .outputs
            .iter()
            .position(|o| o.monitor.connector == connector)
        else {
            return;
        };
        // Its windows keep their place relative to the output's top left, on the primary.
        let gone = self.outputs[i].output.clone();
        let origin = self
            .space
            .output_geometry(&gone)
            .map_or((0, 0).into(), |g| g.loc);
        let orphans: Vec<(Window, Point<i32, Logical>)> = self
            .space
            .elements()
            .filter_map(|w| {
                let r = self.window_rect(w)?;
                (self.output_of_rect(r).as_ref() == Some(&gone))
                    .then(|| (w.clone(), Point::from((r.x, r.y)) - origin))
            })
            .collect();
        let slot = self.outputs.remove(i);
        let layers: Vec<LayerSurface> = layer_map_for_output(&slot.output)
            .layers()
            .cloned()
            .collect();
        {
            let mut map = layer_map_for_output(&slot.output);
            for l in &layers {
                map.unmap_layer(l);
            }
        }
        self.space.unmap_output(&slot.output);
        // Clients hear of it now; one that bound it meanwhile must not get a protocol error (#88).
        self.display_handle
            .disable_global::<Self>(slot.global.clone());
        self.gone_outputs.push((Instant::now(), slot.global));
        self.forget_gone_outputs();
        debug!(connector, "output removed");
        let primary = self.primary_output_after_relayout();
        for l in layers {
            match (&primary, l.user_data().get::<ChosenOutput>().is_some()) {
                (Some(p), true) => {
                    if let Err(e) = layer_map_for_output(p).map_layer(&l) {
                        warn!(%e, "moving a layer surface");
                    }
                }
                _ => l.layer_surface().send_close(),
            }
        }
        self.overrides.clear();
        self.relayout();
        if let Some(g) = self
            .primary_output()
            .and_then(|p| self.space.output_geometry(&p))
        {
            for (w, offset) in orphans {
                let to = g.loc + offset;
                self.place_at(&w, (to.x, to.y));
                self.rescue(&w);
            }
            self.refit_maximized();
            self.update_scales();
            self.refocus_pointer();
        }
    }

    /// The primary as the next arrangement will have it: for moving layers off a removed
    /// output before the outputs are arranged again.
    fn primary_output_after_relayout(&mut self) -> Option<Output> {
        let monitors: Vec<Monitor> = self.outputs.iter().map(|o| o.monitor.clone()).collect();
        let (layout, _) =
            arrangement::resolve(&monitors, &self.arrangements.0, &self.arrangements.1, &[]);
        let name = layout.into_iter().find(|l| l.primary)?.connector;
        self.outputs
            .iter()
            .find(|o| o.monitor.connector == name)
            .map(|o| o.output.clone())
    }

    /// Set output `name`'s scale until the connected monitors change. Returns whether there is
    /// such an output.
    pub fn set_output_scale_of(&mut self, name: &str, scale: f64) -> bool {
        if !(scale.is_finite() && scale > 0.0) || !self.has_output(name) {
            return false;
        }
        self.override_of(name).scale = Some(scale);
        self.relayout();
        true
    }

    /// Set output `name`'s mode (physical pixels) until the connected monitors change; a mode
    /// the monitor did not list is added to its modes. Returns whether there is such an output.
    pub fn set_output_mode(&mut self, name: &str, size: (i32, i32)) -> bool {
        if size.0 <= 0 || size.1 <= 0 {
            return false;
        }
        let Some(slot) = self
            .outputs
            .iter_mut()
            .find(|o| o.monitor.connector == name)
        else {
            return false;
        };
        let m = match slot.monitor.modes.iter().find(|m| m.size() == size) {
            Some(m) => *m,
            None => {
                let m = MonitorMode::from(size);
                slot.monitor.modes.push(m);
                slot.output.add_mode(mode(m));
                m
            }
        };
        self.override_of(name).mode = Some(m);
        self.relayout();
        true
    }

    /// The user's saved arrangements and the administrator's defaults; the outputs are arranged
    /// again (COMP-015).
    pub fn set_arrangements(&mut self, user: Vec<Arrangement>, admin: Vec<Arrangement>) {
        self.arrangements = (user, admin);
        self.applied = None;
        self.overrides.clear();
        self.relayout();
    }

    /// Use `arrangement` for the connected monitors, ahead of the user's saved ones, until
    /// those are set again (SET-006: the Displays page tries an arrangement out, then saves or
    /// reverts it).
    pub fn apply_arrangement(&mut self, arrangement: Arrangement) {
        self.applied = Some(arrangement);
        self.overrides.clear();
        self.relayout();
    }

    pub(crate) fn output_management_mut(&mut self) -> &mut OutputManagementState {
        &mut self.output_management
    }

    /// Tell the clients of output management what changed.
    fn tell_heads(&mut self) {
        let heads = self.head_states();
        self.output_management.update(&self.display_handle, heads);
    }

    /// The connected monitors as output management shows them; one that is no output is off.
    fn head_states(&self) -> Vec<HeadState> {
        let off = |m: &Monitor| HeadState {
            connector: m.connector.clone(),
            identity: m.identity(),
            make: m.make.clone(),
            model: m.model.clone(),
            serial: m.serial.clone(),
            modes: m.modes.clone(),
            enabled: false,
            current: m.modes.first().copied().unwrap_or((0, 0).into()),
            position: (0, 0),
            scale: m.scale,
            rotation: Rotation::Normal,
            primary: false,
        };
        self.connectors
            .iter()
            .filter_map(|c| {
                let Some(slot) = self.outputs.iter().find(|o| o.monitor.connector == *c) else {
                    return self.idle.iter().find(|m| m.connector == *c).map(off);
                };
                let m = &slot.monitor;
                let current = slot
                    .output
                    .current_mode()
                    .and_then(|c| {
                        m.modes
                            .iter()
                            .find(|x| x.size() == (c.size.w, c.size.h) && x.refresh == c.refresh)
                            .copied()
                    })
                    .unwrap_or_else(|| m.modes.first().copied().unwrap_or((0, 0).into()));
                let loc = slot.output.current_location();
                Some(HeadState {
                    enabled: true,
                    current,
                    position: (loc.x, loc.y),
                    scale: slot.output.current_scale().fractional_scale(),
                    rotation: rotation_of(&slot.output),
                    primary: slot.primary,
                    ..off(m)
                })
            })
            .collect()
    }

    /// Where the current arrangement came from.
    pub fn arrangement_source(&self) -> Source {
        self.arrangement_source
    }

    /// The outputs, in the order the backend found them.
    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.outputs
            .iter()
            .map(|slot| {
                let o = &slot.output;
                OutputInfo {
                    name: o.name(),
                    identity: slot.monitor.identity(),
                    geometry: self
                        .space
                        .output_geometry(o)
                        .map_or(Rect::new(0, 0, 0, 0), to_rect),
                    mode: o.current_mode().map_or((0, 0), |m| (m.size.w, m.size.h)),
                    refresh: o.current_mode().map_or(0, |m| m.refresh),
                    scale: o.current_scale().fractional_scale(),
                    rotation: rotation_of(o),
                    primary: slot.primary,
                    usable: self.usable_of(o),
                }
            })
            .collect()
    }

    /// Output `name`'s usable area (COMP-010), in global logical px.
    pub fn usable_area_of(&self, name: &str) -> Option<Rect> {
        let slot = self.outputs.iter().find(|o| o.output.name() == name)?;
        Some(self.usable_of(&slot.output))
    }

    fn has_output(&self, name: &str) -> bool {
        self.outputs.iter().any(|o| o.monitor.connector == name)
    }

    fn override_of(&mut self, name: &str) -> &mut Override {
        let i = match self.overrides.iter().position(|(n, _)| n == name) {
            Some(i) => i,
            None => {
                self.overrides.push((name.to_owned(), Override::default()));
                self.overrides.len() - 1
            }
        };
        &mut self.overrides[i].1
    }

    fn primary_output(&self) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| o.primary)
            .or_else(|| self.outputs.first())
            .map(|o| o.output.clone())
    }

    /// Each output's area in the desktop, in the order of `self.outputs`.
    fn output_rects(&self) -> Vec<Rect> {
        self.outputs
            .iter()
            .map(|o| {
                self.space
                    .output_geometry(&o.output)
                    .map_or(Rect::new(0, 0, 0, 0), to_rect)
            })
            .collect()
    }

    /// An output's area minus its layer surfaces' exclusive zones, in global logical px.
    fn usable_of(&self, output: &Output) -> Rect {
        let at = self
            .space
            .output_geometry(output)
            .map_or((0, 0).into(), |g| g.loc);
        let mut zone = layer_map_for_output(output).non_exclusive_zone();
        zone.loc += at;
        to_rect(zone)
    }

    /// The output a rectangle is mostly on (see [`arrangement::output_for`]).
    fn output_of_rect(&self, r: Rect) -> Option<Output> {
        let i = arrangement::output_for(&self.output_rects(), r)?;
        self.outputs.get(i).map(|o| o.output.clone())
    }

    /// The output under `p`, else the nearest.
    fn output_at(&self, p: (f64, f64)) -> Option<Output> {
        self.output_of_rect(Rect::new(p.0.floor() as i32, p.1.floor() as i32, 1, 1))
    }

    /// Arrange the outputs (COMP-015) and bring everything along: windows follow their output
    /// or come back onto one, maximized windows fit their output's usable area, layer surfaces
    /// the compositor placed follow the primary, surfaces hear their output's scale, and the
    /// pointer stays on an output.
    fn relayout(&mut self) {
        // Each window's output and its place on it, before.
        let before: Vec<(Window, Option<OnOutput>)> = self
            .space
            .elements()
            .map(|w| {
                let on = self.window_rect(w).and_then(|r| {
                    let o = self.output_of_rect(r)?;
                    let g = self.space.output_geometry(&o)?;
                    Some((o, Point::from((r.x, r.y)) - g.loc))
                });
                (w.clone(), on)
            })
            .collect();

        let monitors: Vec<Monitor> = self.outputs.iter().map(|o| o.monitor.clone()).collect();
        let user: Vec<Arrangement> = self
            .applied
            .iter()
            .chain(&self.arrangements.0)
            .cloned()
            .collect();
        let (layout, source) =
            arrangement::resolve(&monitors, &user, &self.arrangements.1, &self.overrides);
        debug!(?layout, ?source, "outputs arranged");
        self.arrangement_source = source;
        for l in layout {
            let Some(slot) = self
                .outputs
                .iter_mut()
                .find(|o| o.monitor.connector == l.connector)
            else {
                continue;
            };
            slot.primary = l.primary;
            slot.output.change_current_state(
                Some(mode(l.mode)),
                Some(transform(l.rotation)),
                Some(output_scale(l.scale)),
                Some(l.position.into()),
            );
            self.space.map_output(&slot.output, l.position);
        }
        for slot in &self.outputs {
            layer_map_for_output(&slot.output).arrange();
        }
        self.move_chosen_layers();

        // Windows follow their output, bottom to top so the stacking stays.
        for (w, on) in before {
            let Some((o, offset)) = on else {
                continue;
            };
            if let Some(g) = self.space.output_geometry(&o) {
                let to = g.loc + offset;
                if self
                    .window_rect(&w)
                    .is_some_and(|r| (r.x, r.y) != (to.x, to.y))
                {
                    self.place_at(&w, (to.x, to.y));
                }
            }
        }
        let windows: Vec<Window> = self.space.elements().cloned().collect();
        for w in &windows {
            self.rescue(w);
        }
        self.space.refresh();
        self.refit_maximized();
        self.refit_fullscreen();
        self.update_scales();
        self.tell_heads();

        let p = self.pointer_location();
        if let Some(q) = arrangement::clamp_point(&self.output_rects(), None, p)
            && q != p
        {
            self.pointer_motion(q, self.last_time);
        } else {
            self.refocus_pointer();
        }
    }

    /// Layer surfaces the compositor placed (their client named no output) go to the primary.
    fn move_chosen_layers(&mut self) {
        let Some(primary) = self.primary_output() else {
            return;
        };
        let mut moved = false;
        for slot in &self.outputs {
            if slot.output == primary {
                continue;
            }
            let chosen: Vec<LayerSurface> = layer_map_for_output(&slot.output)
                .layers()
                .filter(|l| l.user_data().get::<ChosenOutput>().is_some())
                .cloned()
                .collect();
            if chosen.is_empty() {
                continue;
            }
            let mut map = layer_map_for_output(&slot.output);
            for l in &chosen {
                map.unmap_layer(l);
            }
            map.arrange();
            drop(map);
            let mut to = layer_map_for_output(&primary);
            for l in &chosen {
                if let Err(e) = to.map_layer(l) {
                    warn!(%e, "moving a layer surface to the primary output");
                }
            }
            moved = true;
        }
        if moved {
            layer_map_for_output(&primary).arrange();
        }
    }

    /// Bring a window that is not wholly on the outputs onto the one it is mostly on, within its
    /// usable area (#7), and no larger than that as far as it lets itself. Maximized windows are fitted
    /// instead.
    fn rescue(&mut self, w: &Window) {
        if with_wm(w, |d| d.restore.is_some()) {
            return;
        }
        let Some(r) = self.window_rect(w) else {
            return;
        };
        let rects = self.output_rects();
        let covered: i64 = rects.iter().map(|o| arrangement::overlap(*o, r)).sum();
        if covered >= i64::from(r.w) * i64::from(r.h) {
            return;
        }
        let Some(output) = self.output_of_rect(r) else {
            return;
        };
        let usable = self.usable_of(&output);
        let (width, height) = if with_wm(w, |d| d.fullscreen.is_some()) {
            (r.w, r.h)
        } else {
            shrink_into(w, (usable.w, usable.h))
        };
        let to = arrangement::fit_into(Rect::new(r.x, r.y, width, height), usable);
        if to != (r.x, r.y) {
            debug!(?r, ?to, "bringing a window back onto an output");
            self.place_at(w, to);
        }
    }

    /// The scale a surface should draw at: its window's or layer's output's, else that of the
    /// output under the pointer.
    fn scale_for(&self, surface: &WlSurface) -> f64 {
        let output = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .and_then(|w| self.window_rect(w))
            .and_then(|r| self.output_of_rect(r))
            .or_else(|| {
                self.outputs.iter().find_map(|slot| {
                    layer_map_for_output(&slot.output)
                        .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                        .map(|_| slot.output.clone())
                })
            })
            .or_else(|| self.output_at(self.pointer_location()));
        output.map_or(1.0, |o| o.current_scale().fractional_scale())
    }

    /// Tell every window and layer surface the scale of the output it is on (#7, COMP-019).
    fn update_scales(&self) {
        let mut surfaces: Vec<(WlSurface, Output)> = Vec::new();
        for w in self.space.elements() {
            if let (Some(t), Some(o)) = (
                w.toplevel(),
                self.window_rect(w).and_then(|r| self.output_of_rect(r)),
            ) {
                surfaces.push((t.wl_surface().clone(), o));
            }
        }
        if let Some(o) = self.output_at(self.pointer_location()) {
            for w in &self.unmapped {
                if let Some(t) = w.toplevel() {
                    surfaces.push((t.wl_surface().clone(), o.clone()));
                }
            }
        }
        for slot in &self.outputs {
            for l in layer_map_for_output(&slot.output).layers() {
                surfaces.push((l.wl_surface().clone(), slot.output.clone()));
            }
        }
        for (surface, output) in surfaces {
            let scale = output.current_scale();
            with_states(&surface, |states| {
                with_fractional_scale(states, |f| f.set_preferred_scale(scale.fractional_scale()));
                send_surface_state(&surface, states, scale.integer_scale(), Transform::Normal);
            });
        }
    }
}

/// An output and a place on it, relative to its top left.
type OnOutput = (Output, Point<i32, Logical>);

/// Ask `window` to be no larger than `room`, title bar included, down to its own least size. The size
/// that it then has, title bar included.
fn shrink_into(window: &Window, room: (i32, i32)) -> (i32, i32) {
    let size = window.geometry().size;
    let th = title_height(window);
    let Some(t) = window.toplevel() else {
        return (size.w, size.h + th);
    };
    let least = size_limits(t.wl_surface()).0;
    let fits = (
        size.w.min(room.0.max(least.0)).max(1),
        size.h.min((room.1 - th).max(least.1)).max(1),
    );
    if fits != (size.w, size.h) {
        t.with_pending_state(|s| s.size = Some(fits.into()));
        t.send_pending_configure();
    }
    (fits.0, fits.1 + th)
}

/// A rotation as the protocols name it: a quarter against the clock is 90 there.
fn transform(rotation: Rotation) -> Transform {
    match rotation {
        Rotation::Normal => Transform::Normal,
        Rotation::Left => Transform::_90,
        Rotation::UpsideDown => Transform::_180,
        Rotation::Right => Transform::_270,
    }
}

/// How the picture is turned on `output`, which only [`transform`] turned.
pub(crate) fn rotation_of(output: &Output) -> Rotation {
    match output.current_transform() {
        Transform::_90 => Rotation::Left,
        Transform::_180 => Rotation::UpsideDown,
        Transform::_270 => Rotation::Right,
        _ => Rotation::Normal,
    }
}

/// A monitor's mode as an output's.
fn mode(m: MonitorMode) -> Mode {
    Mode {
        size: m.size().into(),
        refresh: m.refresh,
    }
}

impl TabletSeatHandler for State {}

impl FractionalScaleHandler for State {
    /// A new surface is told the scale of its output: the one it is on, or for a surface not
    /// shown yet, the one under the pointer, where a new window goes (COMP-004).
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.scale_for(&surface);
        with_states(&surface, |states| {
            with_fractional_scale(states, |f| f.set_preferred_scale(scale));
        });
    }
}

impl State {
    /// Set the primary output's scale (fractional ones included); every window on it is told
    /// (#72).
    pub fn set_output_scale(&mut self, scale: f64) {
        if let Some(name) = self.primary_output().map(|o| o.name()) {
            self.set_output_scale_of(&name, scale);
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

    /// The primary output as a picture: every surface's current buffer composited in stacking
    /// order (background and bottom layers, windows with their subsurfaces, top and overlay
    /// layers), at the output's logical size, ARGB8888 (COMP-001).
    pub fn screenshot(&self) -> ShmImage {
        match self.primary_output() {
            Some(o) => self.screenshot_of(&o),
            None => ShmImage {
                width: 0,
                height: 0,
                stride: 0,
                format: Format::Argb8888,
                bytes: Vec::new(),
            },
        }
    }

    /// Output `name` as a picture, as [`State::screenshot`] draws the primary.
    pub fn screenshot_output(&self, name: &str) -> Option<ShmImage> {
        let slot = self.outputs.iter().find(|o| o.output.name() == name)?;
        Some(self.screenshot_of(&slot.output))
    }

    fn screenshot_of(&self, output: &Output) -> ShmImage {
        let area = self.space.output_geometry(output).unwrap_or_default();
        let size = (area.size.w.max(0), area.size.h.max(0));
        let pixels = usize::try_from(size.0 * size.1).unwrap_or(0);
        let mut canvas = vec![EMPTY; pixels];
        let map = layer_map_for_output(output);
        let layers = |canvas: &mut [u32], layer: Layer| {
            for l in map.layers_on(layer) {
                if let Some(g) = map.layer_geometry(l) {
                    paint_tree(canvas, size, l.wl_surface(), g.loc);
                }
            }
        };
        layers(&mut canvas, Layer::Background);
        layers(&mut canvas, Layer::Bottom);
        let covered = self.is_covered(output);
        if covered {
            layers(&mut canvas, Layer::Top);
        }
        let focused = self.focused_window();
        for w in self.space.elements() {
            if let (Some(loc), Some(t)) = (self.space.element_location(w), w.toplevel()) {
                paint_tree(
                    &mut canvas,
                    size,
                    t.wl_surface(),
                    loc - w.geometry().loc - area.loc,
                );
            }
            if let Some((look, frame)) = self.title_look(w, focused.as_ref())
                && let Some((bar, bar_size)) = self.paint_title(&look, 1.0)
            {
                let at = (frame.x - area.loc.x, frame.y - area.loc.y);
                blit(&mut canvas, size, &bar, bar_size, at);
            }
        }
        if !covered {
            layers(&mut canvas, Layer::Top);
        }
        layers(&mut canvas, Layer::Overlay);
        ShmImage {
            width: size.0,
            height: size.1,
            stride: size.0 * 4,
            format: Format::Argb8888,
            bytes: canvas.iter().flat_map(|p| p.to_le_bytes()).collect(),
        }
    }

    /// A title bar's pixels at `scale` (premultiplied ARGB) and its size in them, from the painter
    /// made on first use. `None` where it cannot be made: this thread's Slint platform belongs to
    /// someone else.
    pub(crate) fn paint_title(&self, look: &Look, scale: f64) -> Option<(Vec<u32>, Size)> {
        let mut painter = self.painter.borrow_mut();
        let painter = painter.get_or_insert_with(|| match Painter::new() {
            Ok(p) => Some(p),
            Err(e) => {
                warn!(%e, "title bars cannot be drawn");
                None
            }
        });
        Some(painter.as_mut()?.paint(look, scale))
    }

    /// A sign's pixels at `scale` and its size in them, as [`Self::paint_title`].
    pub(crate) fn paint_sign(&self, sign: &Sign, scale: f64) -> Option<(Vec<u32>, Size)> {
        let mut painter = self.sign_painter.borrow_mut();
        let painter = painter.get_or_insert_with(|| match SignPainter::new() {
            Ok(p) => Some(p),
            Err(e) => {
                warn!(%e, "signs cannot be drawn");
                None
            }
        });
        Some(painter.as_mut()?.paint(sign, scale))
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

    /// A scroll wheel turned by `value` (in surface pixels; positive is down or right), with
    /// `v120` the wheel's steps in 120ths of a notch where the device counts them.
    pub fn pointer_axis(&mut self, horizontal: bool, value: f64, v120: Option<i32>, time: u32) {
        self.ctrl_alone = false;
        self.last_time = time;
        let axis = if horizontal {
            Axis::Horizontal
        } else {
            Axis::Vertical
        };
        let mut frame = AxisFrame::new(time)
            .source(AxisSource::Wheel)
            .value(axis, value);
        if let Some(steps) = v120 {
            frame = frame.v120(axis, steps);
        }
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// A frame of output `name` was shown at `time` (a monotonic clock): the windows and layer
    /// surfaces on it that asked to hear about the next frame are told, so they draw again only
    /// when it will be seen (COMP-001: a backend that shows its outputs calls this).
    pub fn send_frames(&self, name: &str, time: Duration) {
        let Some(slot) = self.outputs.iter().find(|o| o.output.name() == name) else {
            return;
        };
        let output = &slot.output;
        let on =
            |_: &WlSurface, _: &smithay::wayland::compositor::SurfaceData| Some(output.clone());
        for w in self.space.elements() {
            if self.space.outputs_for_element(w).contains(output) {
                w.send_frame(output, time, None, on);
            }
        }
        for l in layer_map_for_output(output).layers() {
            l.send_frame(output, time, None, on);
        }
        let cursor = match &self.cursor {
            CursorImageStatus::Surface(s) => Some(s),
            _ => None,
        };
        let loose = cursor
            .into_iter()
            .chain(&self.drag_icon)
            .chain(self.ime_popups.iter().map(|p| p.wl_surface()))
            .filter(|s| s.alive());
        for surface in loose {
            send_frames_surface_tree(surface, output, time, None, on);
        }
    }

    /// The fingers on the screen were taken away without lifting (the device went, or the
    /// system took the touch): clients forget them.
    pub fn touch_cancel(&mut self) {
        let touch = self.touch.clone();
        touch.cancel(self);
    }

    /// The user scrolled with a device of kind `source`: `horizontal` and `vertical` are how far
    /// (in surface pixels; positive is right or down), with a wheel's steps in 120ths of a notch.
    /// A finger that stops reports 0, which ends the scroll for clients that glide on.
    pub fn pointer_scroll(
        &mut self,
        source: AxisSource,
        horizontal: Option<(f64, Option<i32>)>,
        vertical: Option<(f64, Option<i32>)>,
        time: u32,
    ) {
        self.ctrl_alone = false;
        self.last_time = time;
        let mut frame = AxisFrame::new(time).source(source);
        for (axis, amount) in [(Axis::Horizontal, horizontal), (Axis::Vertical, vertical)] {
            let Some((value, v120)) = amount else {
                continue;
            };
            if value == 0.0 && source == AxisSource::Finger {
                frame = frame.stop(axis);
                continue;
            }
            frame = frame.value(axis, value);
            if let Some(steps) = v120 {
                frame = frame.v120(axis, steps);
            }
        }
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// The virtual terminal the user asked for since the last call (COMP-021): the backend that
    /// has the seat goes there.
    pub fn take_vt_request(&mut self) -> Option<i32> {
        self.vt_request.take()
    }

    /// The keyboard lights to show, if they changed since the last call.
    pub(crate) fn take_leds(&mut self) -> Option<LedState> {
        self.leds.take()
    }

    /// The keyboard lights as they should be: for a keyboard plugged in.
    pub(crate) fn leds(&self) -> LedState {
        self.keyboard.led_state()
    }

    /// The output called `name`.
    pub(crate) fn output_named(&self, name: &str) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| o.output.name() == name)
            .map(|o| o.output.clone())
    }

    /// Whether window `id` still exists.
    /// COMP-026: how mice and touchpads behave.
    pub fn pointing(&self) -> Pointing {
        self.pointing
    }

    /// The pointer's size the user chose, if any.
    pub(crate) fn cursor_size(&self) -> Option<u32> {
        self.cursor_size
    }

    pub(crate) fn has_window(&self, id: u64) -> bool {
        self.window_by_id(id).is_some()
    }

    /// What output `name` shows, front to back, in logical pixels from its top left: the
    /// pointer's cursor, a drag's picture, input method popups, the overlay and top layers,
    /// windows with their popups and title bars, and the bottom and background layers.
    pub fn scene(&self, name: &str) -> Vec<SceneItem> {
        let Some(output) = self.output_named(name) else {
            return Vec::new();
        };
        let area = self.space.output_geometry(&output).unwrap_or_default();
        let mut items = Vec::new();
        self.pointer_scene(area, &mut items);
        if let Some((label, _)) = self.sign {
            let sign = Sign {
                label,
                dark: self.dark,
                high_contrast: self.high_contrast,
                text_size: self.text_size,
                font: self.font.clone(),
            };
            let (w, h) = sign.size();
            let at = ((area.size.w - w) / 2, (area.size.h - h) / 2).into();
            items.push(SceneItem::Sign { sign, at });
        }
        for p in self.ime_popups.iter().filter(|p| p.alive()) {
            let Some(origin) = p
                .get_parent()
                .and_then(|parent| self.surface_origin(&parent.surface))
            else {
                continue;
            };
            let mut cursor = p.text_input_rectangle();
            cursor.loc += origin - area.loc;
            let size = sizes(p.wl_surface()).1.unwrap_or((0, 0));
            items.push(SceneItem::Surface {
                surface: p.wl_surface().clone(),
                at: popup_place(to_rect(cursor), size, (area.size.w, area.size.h)).into(),
                cursor: false,
            });
        }
        let map = layer_map_for_output(&output);
        let layers = |items: &mut Vec<SceneItem>, layer: Layer| {
            for l in map.layers_on(layer).rev() {
                if let Some(g) = map.layer_geometry(l) {
                    push_tree(items, l.wl_surface(), g.loc, Point::from((0, 0)));
                }
            }
        };
        layers(&mut items, Layer::Overlay);
        let covered = self.is_covered(&output);
        if !covered {
            layers(&mut items, Layer::Top);
        }
        let focused = self.focused_window();
        for w in self.space.elements().rev() {
            let (Some(loc), Some(t)) = (self.space.element_location(w), w.toplevel()) else {
                continue;
            };
            let content = w.geometry().loc;
            push_tree(
                &mut items,
                t.wl_surface(),
                loc - content - area.loc,
                content,
            );
            if let Some((look, frame)) = self.title_look(w, focused.as_ref()) {
                let window = with_wm(w, |d| d.id);
                let at = Point::from((frame.x, frame.y)) - area.loc;
                let shadow = (!look.maximized).then(|| {
                    let variant = if look.dark {
                        Variant::Dark
                    } else {
                        Variant::Light
                    };
                    SceneItem::Shadow {
                        window,
                        frame: Rect::new(at.x, at.y, frame.w, frame.h),
                        shadow: variant.shadow(if look.active { 3 } else { 2 }),
                    }
                });
                items.push(SceneItem::Title { window, look, at });
                items.extend(shadow);
            }
        }
        if covered {
            layers(&mut items, Layer::Top);
        }
        layers(&mut items, Layer::Bottom);
        layers(&mut items, Layer::Background);
        items.push(SceneItem::Background { dark: self.dark });
        items
    }

    /// Have nothing fade from now on.
    pub fn hold_still(&mut self) {
        self.still = true;
    }

    /// Whether what comes and goes fades (COMP-013). A window that is being moved does not: it may
    /// be coming to another output.
    pub fn motion(&self) -> bool {
        !self.still && !self.reduce_motion && self.grab.is_none()
    }

    /// The windows and menus on the output called `name`, from its top left.
    pub(crate) fn animated(&self, name: &str) -> Vec<(Animated, Rect)> {
        let Some(output) = self.output_named(name) else {
            return Vec::new();
        };
        let area = self.space.output_geometry(&output).unwrap_or_default();
        let windows = self.space.elements().filter_map(|w| {
            let r = self.window_rect(w)?;
            let r = Rect::new(r.x - area.loc.x, r.y - area.loc.y, r.w, r.h);
            let here = r.x < area.size.w && r.y < area.size.h && r.x + r.w > 0 && r.y + r.h > 0;
            here.then(|| (Animated::Window(with_wm(w, |d| d.id)), r))
        });
        let map = layer_map_for_output(&output);
        let menus = map
            .layers_on(Layer::Overlay)
            .filter(|l| has_buffer(l.wl_surface()))
            .filter_map(|l| {
                let id = Animated::Overlay(l.wl_surface().id());
                Some((id, to_rect(map.layer_geometry(l)?)))
            });
        windows.chain(menus).collect()
    }

    /// The cursor and a drag's picture, where they are on the output at `area`.
    fn pointer_scene(
        &self,
        area: smithay::utils::Rectangle<i32, Logical>,
        items: &mut Vec<SceneItem>,
    ) {
        let at = self.pointer.current_location() - area.loc.to_f64();
        let whole: Point<i32, Logical> = at.to_i32_floor();
        let ring = self.ring.map(|_| SceneItem::Ring { at });
        match &self.cursor {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(s) if s.alive() => {
                let hotspot = with_states(s, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .and_then(|d| d.lock().ok().map(|d| d.hotspot))
                        .unwrap_or_default()
                });
                items.push(SceneItem::Surface {
                    surface: s.clone(),
                    at: whole - hotspot,
                    cursor: true,
                });
            }
            CursorImageStatus::Surface(_) => items.push(SceneItem::Cursor {
                icon: CursorIcon::Default,
                at,
            }),
            CursorImageStatus::Named(icon) => items.push(SceneItem::Cursor { icon: *icon, at }),
        }
        if let Some(icon) = self.drag_icon.as_ref().filter(|s| s.alive()) {
            items.push(SceneItem::Surface {
                surface: icon.clone(),
                at: whole,
                cursor: false,
            });
        }
        items.extend(ring);
    }

    /// Where the top left of a window's or layer surface's buffer is, in the desktop.
    fn surface_origin(&self, surface: &WlSurface) -> Option<Point<i32, Logical>> {
        let window = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface));
        if let Some(w) = window {
            return Some(self.space.element_location(w)? - w.geometry().loc);
        }
        self.outputs.iter().find_map(|slot| {
            let at = self.space.output_geometry(&slot.output)?.loc;
            let map = layer_map_for_output(&slot.output);
            let layer = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)?;
            Some(map.layer_geometry(layer)?.loc + at)
        })
    }

    /// How the title bar the compositor draws for `w` looks, and the window's frame; `None` for
    /// a window without one.
    fn title_look(&self, w: &Window, focused: Option<&Window>) -> Option<(Look, Rect)> {
        if title_height(w) == 0 {
            return None;
        }
        let frame = self.window_rect(w)?;
        let look = Look {
            title: self.info(w, frame, false).title.unwrap_or_default(),
            width: frame.w,
            active: focused == Some(w),
            maximized: with_wm(w, |d| d.restore.is_some()),
            hovered: with_wm(w, |d| d.hovered),
            dark: self.dark,
            high_contrast: self.high_contrast,
            text_size: self.text_size,
            font: self.font.clone(),
        };
        Some((look, frame))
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

    fn fullscreen_request(&mut self, surface: ToplevelSurface, output: Option<WlOutput>) {
        match self.mapped_window(surface.wl_surface()) {
            Some(window) => {
                let output = output.and_then(|o| self.named_output(&o));
                self.fullscreen(&window, output);
                self.refocus_pointer();
            }
            None => self.fullscreen_when_mapped(&surface, true),
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        match self.mapped_window(surface.wl_surface()) {
            Some(window) => {
                self.unfullscreen(&window);
                self.refocus_pointer();
            }
            None => self.fullscreen_when_mapped(&surface, false),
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
        if let Err(e) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            warn!(%e, "popup of a surface that is gone");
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
            // The pointer is on what was under it now, without having to move first.
            self.refocus_pointer();
        }
    }
}

/// COMP-003: windows leave their frame to the compositor unless they ask to draw their own.
impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        set_decoration(&toplevel, DecorationMode::ServerSide);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        set_decoration(&toplevel, mode);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        set_decoration(&toplevel, DecorationMode::ServerSide);
    }
}

fn set_decoration(toplevel: &ToplevelSurface, mode: DecorationMode) {
    toplevel.with_pending_state(|s| s.decoration_mode = Some(mode));
    if toplevel.is_initial_configure_sent() {
        toplevel.send_pending_configure();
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
        let named = output.as_ref().and_then(|o| self.named_output(o));
        let layer = LayerSurface::new(surface, namespace);
        if output.is_some() && named.is_none() {
            // Its output has gone, as it would have been closed had it been there (#88).
            layer.layer_surface().send_close();
            return;
        }
        if named.is_none() {
            // The compositor picks: the primary output, and it follows the primary (#7).
            layer.user_data().insert_if_missing(|| ChosenOutput);
        }
        let Some(output) = named.or_else(|| self.primary_output()) else {
            layer.layer_surface().send_close();
            return;
        };
        let mut map = layer_map_for_output(&output);
        if let Err(e) = map.map_layer(&layer) {
            warn!(%e, "mapping layer surface");
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let focus = self.keyboard.current_focus();
        if self.layer_focus_return.is_some()
            && focus
                .as_ref()
                .is_none_or(|f| f == surface.wl_surface() || !f.is_alive())
        {
            self.return_layer_focus();
        }
        for slot in &self.outputs {
            let mut map = layer_map_for_output(&slot.output);
            let layer = map
                .layers()
                .find(|l| l.layer_surface() == &surface)
                .cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
                map.arrange();
            }
        }
        self.refit_maximized();
        self.refocus_pointer();
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    /// COMP-005: a token is good only when the client asked for it with the serial of the latest
    /// input event the seat sent, and sent it to that client: the user just acted in it.
    ///
    /// Every token is kept, so a request with one that is not good still arrives: its window is
    /// marked urgent instead of activated (WLIST-006).
    fn token_created(&mut self, token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        self.xdg_activation_state
            .retain_tokens(|_, d| d.timestamp.elapsed() < TOKEN_LIFETIME);
        let activation = &self.xdg_activation_state;
        self.good_tokens
            .retain(|t| activation.data_for_token(t).is_some());
        let good = match (data.serial.as_ref(), &self.last_input, &data.client_id) {
            (Some((serial, _)), Some((last, client)), Some(asker)) => {
                last == serial && client == asker
            }
            _ => false,
        };
        if good {
            self.good_tokens.insert(token);
        }
        true
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.xdg_activation_state.remove_token(&token);
        let good =
            self.good_tokens.remove(&token) && token_data.timestamp.elapsed() < TOKEN_LIFETIME;
        let known = self
            .space
            .elements()
            .chain(self.minimized.iter())
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &surface))
            .map(|w| with_wm(w, |d| d.id));
        if let Some(id) = known {
            if good {
                self.activate(id);
            } else if self.focused() != Some(id)
                && let Some(w) = self.window_by_id(id)
            {
                // WLIST-006: no good token, so no focus; the window list shows it wants it.
                with_wm(&w, |d| d.urgent = true);
            }
            return;
        }
        if !good {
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

delegate_xdg_activation!(State);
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
delegate_xdg_decoration!(State);
delegate_layer_shell!(State);
