//! Compositor core state: the Wayland globals and the window policy hooks (ADR-0003).
//!
//! Backend-independent. The headless backend (COMP-001, `crate::headless`) drives it today; the
//! winit and DRM/KMS backends drive the same state.
#![forbid(unsafe_code)]

use std::sync::LazyLock;

use smithay::backend::renderer::utils::{RendererSurfaceStateUserData, on_commit_buffer_handler};
use smithay::desktop::{LayerSurface, Space, Window, WindowSurfaceType, layer_map_for_output};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::utils::{IsAlive, Serial, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, get_parent, is_sync_subsurface,
    with_states,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
    WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::{
    delegate_compositor, delegate_layer_shell, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_shell,
};
use tracing::{debug, warn};

use crate::backend::shm::{ShmImage, copy_buffer};
use crate::policy::{self, Rect};

/// Per-client data. Every client the compositor accepts is inserted with one.
#[derive(Debug, Default)]
pub struct ClientState {
    pub compositor: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// Used only for a client that was not inserted with [`ClientState`], which this crate never does.
static FALLBACK_CLIENT_STATE: LazyLock<CompositorClientState> =
    LazyLock::new(CompositorClientState::default);

/// Which output edges a layer surface is anchored to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Edges {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

/// A mapped toplevel as the compositor placed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub app_id: Option<String>,
    pub title: Option<String>,
    /// Window geometry in global logical coordinates.
    pub geometry: Rect,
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
    /// The one seat. It has no input devices in the headless core; backends with input add them.
    pub seat: Seat<State>,
    pub space: Space<Window>,
    /// Toplevels that exist but have not committed a buffer yet, so are not placed.
    pub unmapped: Vec<Window>,
    pub output: Output,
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
    pub fn new(dh: &DisplayHandle, size: (i32, i32)) -> Self {
        let compositor_state = CompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);
        let mut seat_state = SeatState::new();
        let seat = seat_state.new_wl_seat(dh, "seat0");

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

        Self {
            display_handle: dh.clone(),
            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            seat,
            space,
            unmapped: Vec::new(),
            output,
        }
    }

    /// The output's area minus the exclusive zones of its layer surfaces (COMP-010).
    pub fn usable_area(&self) -> Rect {
        to_rect(layer_map_for_output(&self.output).non_exclusive_zone())
    }

    /// The mapped toplevels, bottom to top.
    pub fn windows(&self) -> Vec<WindowInfo> {
        self.space
            .elements()
            .filter_map(|w| {
                let geometry = to_rect(self.space.element_geometry(w)?);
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
                Some(WindowInfo {
                    app_id,
                    title,
                    geometry,
                })
            })
            .collect()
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
        let mut map = layer_map_for_output(&self.output);
        map.cleanup();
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
        // The element location is where the surface origin goes; the window geometry may start
        // inside the surface (client-side shadows), so offset by it.
        self.space
            .map_element(window, (spot.x - geo.loc.x, spot.y - geo.loc.y), true);
    }

    fn toplevel_commit(&mut self, surface: &WlSurface) {
        if let Some(window) = self
            .space
            .elements()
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
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.unmapped.push(Window::new_wayland_window(surface));
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|state| state.geometry = positioner.get_geometry());
        if let Err(e) = surface.send_configure() {
            warn!(%e, "popup configure");
        }
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {
        // Popup grabs need a seat; the headless core has none, so there is nothing to grab.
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
        }
    }
}

delegate_compositor!(State);
delegate_shm!(State);
delegate_output!(State);
delegate_seat!(State);
delegate_xdg_shell!(State);
delegate_layer_shell!(State);
