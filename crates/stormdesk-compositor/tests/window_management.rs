//! COMP-005..010: focus, stacking, move, resize, maximize and minimize, driven
//! through the headless compositor with real Wayland clients. The test feeds the compositor input
//! (`State::pointer_motion`, `pointer_button`, `key`) as a backend would; the clients act as an
//! application with its own title bar would: they ask to move, maximize or minimize, and draw at
//! whatever size they are configured to. COMP-009-a kills the shell the compositor launched
//! while windows are open. COMP-002 and COMP-015 add and remove outputs under them (#7).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use smithay_client_toolkit::activation::{ActivationHandler, ActivationState, RequestData};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop::channel;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_activation, delegate_compositor, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm, delegate_xdg_shell, delegate_xdg_window,
    registry_handlers,
};
use stormdesk_compositor::arrangement::{ArrangementFile, Monitor, Screens, Source};
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::policy::Rect;
use stormdesk_compositor::scene::SceneItem;
use stormdesk_compositor::state::codes::{
    BTN_LEFT, BTN_RIGHT, KEY_DOWN, KEY_LEFTALT, KEY_LEFTMETA, KEY_P, KEY_UP,
};
use stormdesk_compositor::state::{LOGOUT_GRACE, State, WindowInfo};
use stormdesk_proto::ipc::{
    After, CompositorToShell, ShellToCompositor, ShellWindow, WindowId, read_frame, write_frame,
};
use stormdesk_proto::{COMPOSITOR_SOCKET_ENV, PANEL_NAMESPACE, PROTO_VERSION};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};

const LIMIT: Duration = Duration::from_secs(10);

/// What a test client does with a press on its window: what an application with its own title
/// bar or border does.
#[derive(Debug, Clone, Copy)]
enum OnPress {
    Nothing,
    Move,
    Resize(ResizeEdge),
}

#[derive(Debug)]
enum Cmd {
    Maximize,
    Unmaximize,
    Minimize,
    Fullscreen,
    Unfullscreen,
    OnPress(OnPress),
    /// Ask to move with the serial of the last press it was sent.
    Move,
    /// Ask for an activation token with the serial of the last press it was sent.
    RequestToken,
    /// Ask for an activation token with no serial.
    RequestTokenWithoutSerial,
    Activate(String),
    /// A layer surface's keyboard interactivity, committed.
    Keyboard(KeyboardInteractivity),
}

#[derive(Debug)]
enum Report {
    Pressed,
    Token(String),
    /// A request was sent and flushed.
    Sent,
    /// The compositor asked the window to close.
    CloseRequested,
}

enum Surface {
    Window(Window),
    Layer(LayerSurface),
}

struct Client {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    pool: SlotPool,
    activation: ActivationState,
    surface: Surface,
    /// The size to draw before the compositor suggests one.
    own_size: (u32, u32),
    drawn: Option<(u32, u32)>,
    pointer: Option<wl_pointer::WlPointer>,
    seat: Option<wl_seat::WlSeat>,
    last_press: Option<u32>,
    on_press: OnPress,
    reports: mpsc::Sender<Report>,
    _xdg: Option<XdgShell>,
    _layer_shell: Option<LayerShell>,
}

impl Client {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match &self.surface {
            Surface::Window(w) => w.wl_surface(),
            Surface::Layer(l) => l.wl_surface(),
        }
    }

    fn window(&self) -> &Window {
        match &self.surface {
            Surface::Window(w) => w,
            Surface::Layer(_) => panic!("not a window"),
        }
    }

    fn draw(&mut self, width: u32, height: u32) {
        let (buffer, canvas) = self
            .pool
            .create_buffer(
                width as i32,
                height as i32,
                width as i32 * 4,
                wl_shm::Format::Argb8888,
            )
            .unwrap();
        for px in canvas.as_chunks_mut::<4>().0.iter_mut() {
            px.copy_from_slice(&0xff20_4060u32.to_le_bytes());
        }
        let surface = self.wl_surface().clone();
        surface.damage_buffer(0, 0, width as i32, height as i32);
        buffer.attach_to(&surface).unwrap();
        surface.commit();
        self.drawn = Some((width, height));
    }

    fn command(&mut self, cmd: Cmd, qh: &QueueHandle<Self>) {
        match cmd {
            Cmd::Maximize => self.window().set_maximized(),
            Cmd::Unmaximize => self.window().unset_maximized(),
            Cmd::Minimize => self.window().set_minimized(),
            Cmd::Fullscreen => self.window().set_fullscreen(None),
            Cmd::Unfullscreen => self.window().unset_fullscreen(),
            Cmd::OnPress(p) => self.on_press = p,
            Cmd::Move => {
                if let (Some(seat), Some(serial)) = (&self.seat, self.last_press) {
                    self.window().move_(seat, serial);
                }
            }
            Cmd::RequestToken => {
                let seat_and_serial = self.seat.clone().zip(self.last_press);
                self.activation.request_token(
                    qh,
                    RequestData {
                        app_id: None,
                        seat_and_serial,
                        surface: Some(self.wl_surface().clone()),
                    },
                );
                return;
            }
            Cmd::RequestTokenWithoutSerial => {
                self.activation.request_token(
                    qh,
                    RequestData {
                        app_id: None,
                        seat_and_serial: None,
                        surface: Some(self.wl_surface().clone()),
                    },
                );
                return;
            }
            Cmd::Activate(token) => {
                let surface = self.wl_surface().clone();
                self.activation.activate::<Self>(&surface, token);
            }
            Cmd::Keyboard(k) => {
                if let Surface::Layer(l) = &self.surface {
                    l.set_keyboard_interactivity(k);
                    l.commit();
                }
            }
        }
        let _ = self.reports.send(Report::Sent);
    }
}

#[derive(Debug, Clone)]
enum Role {
    Toplevel {
        app_id: String,
        size: (u32, u32),
    },
    BottomBar {
        height: u32,
    },
    /// A bar like the shell's panel: its namespace, and the keyboard on demand (PANEL-009).
    Panel {
        height: u32,
    },
}

struct Running {
    cmds: channel::Sender<Option<Cmd>>,
    reports: mpsc::Receiver<Report>,
    thread: JoinHandle<()>,
}

impl Running {
    fn send(&self, cmd: Cmd) {
        self.cmds.send(Some(cmd)).unwrap();
    }

    fn finish(self) {
        let _ = self.cmds.send(None);
        self.thread.join().unwrap();
    }

    /// Run the compositor until this client reports something that `want` accepts.
    fn wait(&self, comp: &mut Headless, mut want: impl FnMut(&Report) -> bool) -> Report {
        let end = std::time::Instant::now() + LIMIT;
        loop {
            while let Ok(r) = self.reports.try_recv() {
                if want(&r) {
                    return r;
                }
            }
            assert!(std::time::Instant::now() < end, "client never reported");
            comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    /// Send `cmd` and run the compositor until the client has sent the request and the
    /// compositor has handled it.
    fn request(&self, comp: &mut Headless, cmd: Cmd) {
        self.send(cmd);
        self.wait(comp, |r| matches!(r, Report::Sent));
        settle(comp);
    }

    fn token(&self, comp: &mut Headless, cmd: Cmd) -> String {
        self.send(cmd);
        match self.wait(comp, |r| matches!(r, Report::Token(_))) {
            Report::Token(t) => t,
            _ => unreachable!(),
        }
    }

    fn pressed_since(&self) -> bool {
        let mut pressed = false;
        while let Ok(r) = self.reports.try_recv() {
            pressed |= matches!(r, Report::Pressed);
        }
        pressed
    }
}

fn start(comp: &mut Headless, role: Role) -> Running {
    let stream = comp.connect().unwrap();
    let (cmds, cmd_rx) = channel::channel::<Option<Cmd>>();
    let (report_tx, reports) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        let (globals, queue) = registry_queue_init::<Client>(&conn).unwrap();
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).unwrap();
        let shm = Shm::bind(&globals, &qh).unwrap();
        let wl_surface = compositor.create_surface(&qh);
        let (mut xdg_global, mut layer_global) = (None, None);
        let (surface, own_size) = match &role {
            Role::Toplevel { app_id, size } => {
                let xdg = XdgShell::bind(&globals, &qh).unwrap();
                // These tests are of window policy on the client's own geometry: the client
                // does not use xdg-decoration, so the compositor draws no title bar (COMP-003).
                let window = xdg.create_window(wl_surface, WindowDecorations::ClientOnly, &qh);
                window.set_app_id(app_id.clone());
                window.set_title(app_id.clone());
                window.commit();
                xdg_global = Some(xdg);
                (Surface::Window(window), *size)
            }
            Role::BottomBar { height } | Role::Panel { height } => {
                let shell = LayerShell::bind(&globals, &qh).unwrap();
                let panel = matches!(role, Role::Panel { .. });
                let namespace = if panel { PANEL_NAMESPACE } else { "test-bar" };
                let layer = shell.create_layer_surface(
                    &qh,
                    wl_surface,
                    Layer::Top,
                    Some(namespace.to_string()),
                    None,
                );
                if panel {
                    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
                }
                layer.set_anchor(Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
                layer.set_size(0, *height);
                layer.set_exclusive_zone(*height as i32);
                layer.commit();
                layer_global = Some(shell);
                (Surface::Layer(layer), (1, *height))
            }
        };
        let mut client = Client {
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            pool: SlotPool::new(1920 * 1080 * 4, &shm).unwrap(),
            activation: ActivationState::bind(&globals, &qh).unwrap(),
            shm,
            surface,
            own_size,
            drawn: None,
            pointer: None,
            seat: None,
            last_press: None,
            on_press: OnPress::Nothing,
            reports: report_tx,
            _xdg: xdg_global,
            _layer_shell: layer_global,
        };
        let mut event_loop: EventLoop<Client> = EventLoop::try_new().unwrap();
        WaylandSource::new(conn.clone(), queue)
            .insert(event_loop.handle())
            .unwrap();
        let stop = std::rc::Rc::new(std::cell::Cell::new(false));
        let stopped = stop.clone();
        event_loop
            .handle()
            .insert_source(cmd_rx, move |event, _, client: &mut Client| match event {
                channel::Event::Msg(Some(cmd)) => {
                    client.command(cmd, &qh);
                }
                channel::Event::Msg(None) | channel::Event::Closed => stopped.set(true),
            })
            .unwrap();
        while !stop.get() {
            conn.flush().unwrap();
            event_loop
                .dispatch(Some(Duration::from_millis(20)), &mut client)
                .unwrap();
            conn.flush().unwrap();
        }
    });
    Running {
        cmds,
        reports,
        thread,
    }
}

impl CompositorHandler for Client {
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

impl OutputHandler for Client {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for Client {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        let _ = self.reports.send(Report::CloseRequested);
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        // Draw at the size the compositor asks for, or at its own size when it asks for none.
        let size = match configure.new_size {
            (Some(w), Some(h)) => (w.get(), h.get()),
            _ => self.drawn.unwrap_or(self.own_size),
        };
        if self.drawn != Some(size) {
            self.draw(size.0, size.1);
        }
    }
}

impl LayerShellHandler for Client {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {}
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let (w, h) = configure.new_size;
        let size = (w.max(1), h.max(1));
        if self.drawn != Some(size) {
            self.draw(size.0, size.1);
        }
    }
}

impl SeatHandler for Client {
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
            self.pointer = Some(self.seat_state.get_pointer(qh, &seat).unwrap());
            self.seat = Some(seat);
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        _: Capability,
    ) {
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for Client {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            if let PointerEventKind::Press { serial, .. } = e.kind {
                self.last_press = Some(serial);
                if let (Some(seat), Surface::Window(window)) = (&self.seat, &self.surface) {
                    match self.on_press {
                        OnPress::Nothing => {}
                        OnPress::Move => window.move_(seat, serial),
                        OnPress::Resize(edge) => window.resize(seat, serial, edge),
                    }
                }
                let _ = self.reports.send(Report::Pressed);
            }
        }
    }
}

impl ActivationHandler for Client {
    type RequestData = RequestData;
    fn new_token(&mut self, token: String, _: &RequestData) {
        let _ = self.reports.send(Report::Token(token));
    }
}

impl ShmHandler for Client {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Client {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Client);
delegate_output!(Client);
delegate_shm!(Client);
delegate_seat!(Client);
delegate_pointer!(Client);
delegate_xdg_shell!(Client);
delegate_xdg_window!(Client);
delegate_layer!(Client);
delegate_activation!(Client);
delegate_registry!(Client);

fn toplevel(app_id: &str, w: u32, h: u32) -> Role {
    Role::Toplevel {
        app_id: app_id.into(),
        size: (w, h),
    }
}

/// Dispatch for a short while so what clients just sent is handled.
fn settle(comp: &mut Headless) {
    comp.run_until(Duration::from_millis(150), |_| false)
        .unwrap();
}

fn window(state: &State, app_id: &str) -> Option<WindowInfo> {
    state
        .windows()
        .into_iter()
        .find(|w| w.app_id.as_deref() == Some(app_id))
}

fn geometry_is(comp: &mut Headless, app_id: &str, want: Rect) -> bool {
    comp.run_until(LIMIT, |s| {
        window(s, app_id).is_some_and(|w| w.geometry == want)
    })
    .unwrap()
}

fn id(comp: &Headless, app_id: &str) -> u64 {
    window(comp.state(), app_id).unwrap().id
}

fn top(state: &State) -> Option<String> {
    state.windows().last().and_then(|w| w.app_id.clone())
}

/// A click: move there, press and release the left button.
fn click(comp: &mut Headless, p: (f64, f64)) {
    let s = comp.state_mut();
    s.pointer_motion(p, 1);
    s.pointer_button(BTN_LEFT, true, 2);
    s.pointer_button(BTN_LEFT, false, 3);
    settle(comp);
}

/// Super plus `key`, pressed and released.
fn super_key(comp: &mut Headless, key: u32) {
    let s = comp.state_mut();
    s.key(KEY_LEFTMETA, true, 1);
    s.key(key, true, 2);
    s.key(key, false, 3);
    s.key(KEY_LEFTMETA, false, 4);
    settle(comp);
}

/// Two 800×600 windows: A centred at (560, 240), B cascaded on top of it at (592, 272).
fn two_windows(comp: &mut Headless) -> (Running, Running) {
    let a = start(comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    let b = start(comp, toplevel("org.stormdesk.B", 800, 600));
    assert!(geometry_is(
        comp,
        "org.stormdesk.B",
        Rect::new(592, 272, 800, 600)
    ));
    (a, b)
}

/// COMP-005: a click focuses and raises the window clicked, and the click reaches it. New windows
/// do not take focus.
#[test]
fn comp_005_click_focuses_and_raises() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    assert_eq!(comp.state().focused(), None, "a new window took focus");
    assert_eq!(top(comp.state()).as_deref(), Some("org.stormdesk.B"));

    // (570, 250) is on A only: B starts at (592, 272).
    click(&mut comp, (570.0, 250.0));
    let a_id = id(&comp, "org.stormdesk.A");
    assert_eq!(comp.state().focused(), Some(a_id));
    assert_eq!(top(comp.state()).as_deref(), Some("org.stormdesk.A"));
    assert!(window(comp.state(), "org.stormdesk.A").unwrap().focused);
    a.wait(&mut comp, |r| matches!(r, Report::Pressed));

    // (1380, 860) is on B only: A ends at (1360, 840).
    click(&mut comp, (1380.0, 860.0));
    assert_eq!(comp.state().focused(), Some(id(&comp, "org.stormdesk.B")));
    assert_eq!(top(comp.state()).as_deref(), Some("org.stormdesk.B"));
    assert!(!window(comp.state(), "org.stormdesk.A").unwrap().focused);

    // A third window opens on top, but B keeps focus.
    let c = start(&mut comp, toplevel("org.stormdesk.C", 320, 200));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 3).unwrap());
    settle(&mut comp);
    assert_eq!(comp.state().focused(), Some(id(&comp, "org.stormdesk.B")));
    a.finish();
    b.finish();
    c.finish();
}

/// COMP-005: when a window closes, a click reaches the window that was under it, although the
/// pointer has not moved since; the keyboard goes to it only with that click.
#[test]
fn comp_005_a_click_after_a_window_closed() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    // On both windows, B on top.
    click(&mut comp, (900.0, 500.0));
    b.wait(&mut comp, |r| matches!(r, Report::Pressed));
    b.finish();
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    settle(&mut comp);
    assert_eq!(comp.state().focused(), None, "A took focus by itself");
    let s = comp.state_mut();
    s.pointer_button(BTN_LEFT, true, 10);
    s.pointer_button(BTN_LEFT, false, 11);
    a.wait(&mut comp, |r| matches!(r, Report::Pressed));
    assert_eq!(comp.state().focused(), Some(id(&comp, "org.stormdesk.A")));
    a.finish();
}

/// COMP-005: focus moves without a click only with an activation token the user's latest input
/// made good.
#[test]
fn comp_005_activation_tokens() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    let (a_id, b_id) = (id(&comp, "org.stormdesk.A"), id(&comp, "org.stormdesk.B"));

    // The user clicks A, and A hands B a token made with that click: B may take focus.
    click(&mut comp, (570.0, 250.0));
    a.wait(&mut comp, |r| matches!(r, Report::Pressed));
    assert_eq!(comp.state().focused(), Some(a_id));
    let token = a.token(&mut comp, Cmd::RequestToken);
    b.request(&mut comp, Cmd::Activate(token));
    assert!(
        comp.run_until(LIMIT, |s| s.focused() == Some(b_id))
            .unwrap(),
        "a good token did not move focus"
    );
    assert_eq!(top(comp.state()).as_deref(), Some("org.stormdesk.B"));

    // A token asked for without a serial is no good.
    let token = b.token(&mut comp, Cmd::RequestTokenWithoutSerial);
    a.request(&mut comp, Cmd::Activate(token));
    assert_eq!(comp.state().focused(), Some(b_id));

    // Once the user has clicked B, A's old click no longer makes a good token.
    click(&mut comp, (1380.0, 860.0));
    b.wait(&mut comp, |r| matches!(r, Report::Pressed));
    let token = a.token(&mut comp, Cmd::RequestToken);
    a.request(&mut comp, Cmd::Activate(token));
    assert_eq!(comp.state().focused(), Some(b_id));
    assert_eq!(top(comp.state()).as_deref(), Some("org.stormdesk.B"));
    a.finish();
    b.finish();
}

/// COMP-006: Super+drag moves a window; the client never sees the press.
#[test]
fn comp_006_super_drag_moves() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    settle(&mut comp);
    let s = comp.state_mut();
    s.key(KEY_LEFTMETA, true, 1);
    s.pointer_motion((600.0, 300.0), 2);
    s.pointer_button(BTN_LEFT, true, 3);
    s.pointer_motion((700.0, 350.0), 4);
    s.pointer_button(BTN_LEFT, false, 5);
    s.key(KEY_LEFTMETA, false, 6);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(660, 290, 800, 600)
    ));
    settle(&mut comp);
    assert!(!a.pressed_since(), "the client saw a Super+drag press");
    assert_eq!(comp.state().focused(), Some(id(&comp, "org.stormdesk.A")));
    a.finish();
}

/// COMP-006: a client's move request on a press (its title bar) moves it until the release.
#[test]
fn comp_006_title_bar_drag_moves() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    a.request(&mut comp, Cmd::OnPress(OnPress::Move));
    let s = comp.state_mut();
    s.pointer_motion((600.0, 250.0), 1);
    s.pointer_button(BTN_LEFT, true, 2);
    a.wait(&mut comp, |r| matches!(r, Report::Pressed));
    settle(&mut comp);
    comp.state_mut().pointer_motion((650.0, 300.0), 3);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(610, 290, 800, 600)
    ));
    comp.state_mut().pointer_button(BTN_LEFT, false, 4);
    comp.state_mut().pointer_motion((900.0, 600.0), 5);
    settle(&mut comp);
    assert_eq!(
        window(comp.state(), "org.stormdesk.A").unwrap().geometry,
        Rect::new(610, 290, 800, 600),
        "the window kept moving after the release"
    );

    // A move request with the serial of a press whose button is up again is refused.
    a.request(&mut comp, Cmd::Move);
    comp.state_mut().pointer_motion((700.0, 400.0), 6);
    settle(&mut comp);
    assert_eq!(
        window(comp.state(), "org.stormdesk.A").unwrap().geometry,
        Rect::new(610, 290, 800, 600)
    );
    a.finish();
}

/// COMP-006: a drag in the 8 px border resizes; the edges not dragged stay put.
#[test]
fn comp_006_border_resize() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    settle(&mut comp);

    // Right border: 1360..1368.
    let s = comp.state_mut();
    s.pointer_motion((1363.0, 500.0), 1);
    s.pointer_button(BTN_LEFT, true, 2);
    s.pointer_motion((1463.0, 500.0), 3);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 900, 600)
    ));
    comp.state_mut().pointer_button(BTN_LEFT, false, 4);
    settle(&mut comp);

    // Left border, dragged 50 px left: the right edge stays at 1460.
    let s = comp.state_mut();
    s.pointer_motion((555.0, 500.0), 5);
    s.pointer_button(BTN_LEFT, true, 6);
    s.pointer_motion((505.0, 500.0), 7);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(510, 240, 950, 600)
    ));
    comp.state_mut().pointer_button(BTN_LEFT, false, 8);
    settle(&mut comp);
    assert!(!a.pressed_since(), "a border press reached the client");
    a.finish();
}

/// COMP-006: Super+right-drag near a corner resizes from that corner, and a client's resize
/// request (its own border) resizes too.
#[test]
fn comp_006_super_right_drag_and_client_resize() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    settle(&mut comp);
    let s = comp.state_mut();
    s.key(KEY_LEFTMETA, true, 1);
    s.pointer_motion((1300.0, 800.0), 2);
    s.pointer_button(BTN_RIGHT, true, 3);
    s.pointer_motion((1350.0, 850.0), 4);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 850, 650)
    ));
    let s = comp.state_mut();
    s.pointer_button(BTN_RIGHT, false, 5);
    s.key(KEY_LEFTMETA, false, 6);
    settle(&mut comp);

    a.request(
        &mut comp,
        Cmd::OnPress(OnPress::Resize(ResizeEdge::TopLeft)),
    );
    comp.state_mut().pointer_motion((570.0, 250.0), 7);
    comp.state_mut().pointer_button(BTN_LEFT, true, 8);
    a.wait(&mut comp, |r| matches!(r, Report::Pressed));
    settle(&mut comp);
    comp.state_mut().pointer_motion((540.0, 230.0), 9);
    // The bottom-right corner stays at (1410, 890).
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(530, 220, 880, 670)
    ));
    comp.state_mut().pointer_button(BTN_LEFT, false, 10);
    settle(&mut comp);
    a.finish();
}

/// COMP-007 and COMP-010-a: with a 40 px bottom bar, a maximized window is 1920×1040, and
/// unmaximize restores its geometry.
#[test]
fn comp_007_maximize_respects_panel_and_restores() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let bar = start(&mut comp, Role::BottomBar { height: 40 });
    assert!(
        comp.run_until(LIMIT, |s| s.usable_area() == Rect::new(0, 0, 1920, 1040))
            .unwrap()
    );
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 220, 800, 600)
    ));

    a.request(&mut comp, Cmd::Maximize);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1040)
    ));
    assert!(window(comp.state(), "org.stormdesk.A").unwrap().maximized);

    a.request(&mut comp, Cmd::Unmaximize);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 220, 800, 600)
    ));
    assert!(!window(comp.state(), "org.stormdesk.A").unwrap().maximized);
    a.finish();
    bar.finish();
}

/// COMP-007: Super+Up maximizes the focused window, Super+Down restores it, and a Super+drag of a
/// maximized window restores its size under the pointer.
#[test]
fn comp_007_super_up_and_drag_restore() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    click(&mut comp, (600.0, 300.0));

    super_key(&mut comp, KEY_UP);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1080)
    ));
    super_key(&mut comp, KEY_DOWN);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));

    super_key(&mut comp, KEY_UP);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1080)
    ));
    // Pointer three quarters across: the 800 px window comes back three quarters under it.
    let s = comp.state_mut();
    s.key(KEY_LEFTMETA, true, 10);
    s.pointer_motion((1440.0, 10.0), 11);
    s.pointer_button(BTN_LEFT, true, 12);
    s.pointer_motion((1440.0, 110.0), 13);
    s.pointer_button(BTN_LEFT, false, 14);
    s.key(KEY_LEFTMETA, false, 15);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(840, 100, 800, 600)
    ));
    assert!(!window(comp.state(), "org.stormdesk.A").unwrap().maximized);
    a.finish();
}

/// COMP-008: minimize hides the window and drops its focus; activating it from the window list
/// brings it back where it was, focused.
#[test]
fn comp_008_minimize_and_restore() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    click(&mut comp, (570.0, 250.0));
    let a_id = id(&comp, "org.stormdesk.A");
    assert_eq!(comp.state().focused(), Some(a_id));

    a.request(&mut comp, Cmd::Minimize);
    assert!(
        comp.run_until(LIMIT, |s| window(s, "org.stormdesk.A").is_none())
            .unwrap(),
        "minimize did not hide the window"
    );
    let minimized = comp.state().minimized();
    assert_eq!(minimized.len(), 1);
    assert_eq!(minimized[0].id, a_id);
    assert_eq!(minimized[0].geometry, Rect::new(560, 240, 800, 600));
    assert_eq!(
        comp.state().focused(),
        None,
        "focus moved to a window not acted on"
    );

    // A click where A was lands on B now.
    click(&mut comp, (1380.0, 860.0));
    assert_eq!(comp.state().focused(), Some(id(&comp, "org.stormdesk.B")));

    assert!(comp.state_mut().activate(a_id));
    settle(&mut comp);
    assert!(comp.state().minimized().is_empty());
    let a_info = window(comp.state(), "org.stormdesk.A").unwrap();
    assert_eq!(a_info.geometry, Rect::new(560, 240, 800, 600));
    assert!(a_info.focused);
    assert_eq!(top(comp.state()).as_deref(), Some("org.stormdesk.A"));
    assert!(
        !comp.state_mut().activate(9999),
        "an unknown id was activated"
    );
    a.finish();
    b.finish();
}

/// COMP-010: a maximized window shrinks when a panel with an exclusive zone appears, and grows
/// back when it goes.
#[test]
fn comp_010_maximized_window_follows_exclusive_zone() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    a.request(&mut comp, Cmd::Maximize);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1080)
    ));

    let bar = start(&mut comp, Role::BottomBar { height: 40 });
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1040)
    ));
    bar.finish();
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1080)
    ));

    a.request(&mut comp, Cmd::Unmaximize);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    a.finish();
}

/// Run as the shell by `comp_009_a_shell_restarts_windows_stay`: say Hello on the compositor's
/// socket, then hold the connection until killed.
#[test]
#[ignore = "helper: the shell process of comp_009_a_shell_restarts_windows_stay"]
fn shell_helper() {
    let Some(path) = std::env::var_os(COMPOSITOR_SOCKET_ENV) else {
        return;
    };
    let mut s = UnixStream::connect(path).unwrap();
    write_frame(
        &mut s,
        &ShellToCompositor::Hello {
            proto_version: PROTO_VERSION,
        },
    )
    .unwrap();
    let w: CompositorToShell = read_frame(&mut s).unwrap();
    assert_eq!(
        w,
        CompositorToShell::Welcome {
            proto_version: PROTO_VERSION
        }
    );
    let mut rest = Vec::new();
    let _ = s.read_to_end(&mut rest);
}

/// COMP-009-a: with two windows open, the shell is killed; a new shell is linked within 2 s and
/// both windows stay mapped where they were.
#[test]
fn comp_009_a_shell_restarts_windows_stay() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let dir = std::env::temp_dir().join(format!("sd-wm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    comp.serve_ipc(&dir.join("c.sock")).unwrap();
    comp.launch_shell(
        std::env::current_exe().unwrap(),
        ["shell_helper", "--exact", "--ignored", "--test-threads=1"],
        None,
    )
    .unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while comp.shell_links() != 1 && std::time::Instant::now() < end {
        comp.dispatch(Duration::from_millis(20)).unwrap();
    }
    assert_eq!(comp.shell_links(), 1, "the shell never linked");
    let (a, b) = two_windows(&mut comp);
    let before = comp.state().windows();
    let old = comp.shell_pid().unwrap();

    let killed = std::time::Instant::now();
    let status = std::process::Command::new("kill")
        .args(["-9", &old.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let end = killed + Duration::from_secs(5);
    while !(comp.shell_pid().is_some_and(|p| p != old) && comp.shell_links() == 1)
        && std::time::Instant::now() < end
    {
        comp.dispatch(Duration::from_millis(20)).unwrap();
    }
    let took = killed.elapsed();
    assert!(
        comp.shell_pid().is_some_and(|p| p != old) && comp.shell_links() == 1,
        "no new shell linked"
    );
    assert!(took < Duration::from_secs(2), "the new shell took {took:?}");
    assert_eq!(comp.state().windows(), before, "the windows changed");
    a.finish();
    b.finish();
}

/// A second headless monitor, `headless-N` with serial `N`.
fn monitor(n: u32, mode: (i32, i32)) -> Monitor {
    Monitor {
        connector: format!("headless-{n}"),
        make: "stormdesk".into(),
        model: "headless".into(),
        serial: n.to_string(),
        modes: vec![mode.into()],
        scale: 1.0,
    }
}

fn output_rect(state: &State, name: &str) -> Rect {
    state
        .outputs()
        .into_iter()
        .find(|o| o.name == name)
        .unwrap()
        .geometry
}

/// Super+drag from `from` to `to`.
fn super_drag(comp: &mut Headless, from: (f64, f64), to: (f64, f64)) {
    let s = comp.state_mut();
    s.key(KEY_LEFTMETA, true, 1);
    s.pointer_motion(from, 2);
    s.pointer_button(BTN_LEFT, true, 3);
    s.pointer_motion(to, 4);
    s.pointer_button(BTN_LEFT, false, 5);
    s.key(KEY_LEFTMETA, false, 6);
    settle(comp);
}

/// COMP-002 and COMP-015-a: a second monitor goes right of the first; the pointer crosses the
/// shared edge and stops at the outer one.
#[test]
fn comp_015_a_pointer_crosses_shared_edges() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    comp.state_mut().add_output(monitor(2, (1920, 1080)));
    let s = comp.state_mut();
    assert_eq!(s.arrangement_source(), Source::SideBySide);
    assert_eq!(output_rect(s, "headless-1"), Rect::new(0, 0, 1920, 1080));
    assert_eq!(output_rect(s, "headless-2"), Rect::new(1920, 0, 1920, 1080));
    assert!(s.outputs()[0].primary && !s.outputs()[1].primary);

    s.pointer_motion((1900.0, 500.0), 1);
    s.pointer_motion((1940.0, 500.0), 2);
    assert_eq!(
        s.pointer_position(),
        (1940.0, 500.0),
        "on the second output"
    );
    s.pointer_motion((4000.0, 500.0), 3);
    assert_eq!(
        s.pointer_position(),
        (3839.0, 500.0),
        "stopped at the outer edge"
    );
    s.pointer_motion((2000.0, -50.0), 4);
    assert_eq!(
        s.pointer_position(),
        (2000.0, 0.0),
        "stopped at the top edge"
    );
}

/// COMP-015-b: a window dragged by its move grab from the first output to the second is shown
/// there with its size unchanged, and is told the second output's scale.
#[test]
fn comp_015_b_windows_move_between_outputs() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    comp.state_mut().add_output(monitor(2, (1920, 1080)));
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(560, 240, 800, 600)
    ));
    assert_eq!(
        window(comp.state(), "org.stormdesk.A")
            .unwrap()
            .output
            .as_deref(),
        Some("headless-1")
    );
    super_drag(&mut comp, (600.0, 300.0), (2520.0, 300.0));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(2480, 240, 800, 600)
    ));
    assert_eq!(
        window(comp.state(), "org.stormdesk.A")
            .unwrap()
            .output
            .as_deref(),
        Some("headless-2")
    );

    // A new window goes on the output under the pointer (COMP-004).
    let b = start(&mut comp, toplevel("org.stormdesk.B", 400, 300));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.B",
        Rect::new(1920 + 760, 390, 400, 300)
    ));
    a.finish();
    b.finish();
}

/// COMP-015-c: the administrator's default puts the second monitor above the first when the user
/// has no saved arrangement for these monitors; the user's own arrangement wins where there is
/// one.
#[test]
fn comp_015_c_administrator_default_and_saved_arrangement() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let admin = ArrangementFile::parse(
        r#"
        [[arrangement]]
        [[arrangement.monitor]]
        connector = "headless-1"
        x = 0
        y = 0
        [[arrangement.monitor]]
        connector = "headless-2"
        x = 0
        y = -1080
        "#,
    )
    .unwrap();
    let user = ArrangementFile::parse(
        r#"
        [[arrangement]]
        [[arrangement.monitor]]
        identity = "stormdesk headless"
        x = 2560
        y = 0
        [[arrangement.monitor]]
        identity = "stormdesk headless 3"
        x = 0
        y = 0
        width = 5120
        height = 2880
        scale = 2.0
        primary = true
        "#,
    )
    .unwrap();
    comp.state_mut()
        .set_arrangements(user.arrangement, admin.arrangement);
    comp.state_mut().add_output(monitor(2, (1920, 1080)));
    let s = comp.state();
    assert_eq!(s.arrangement_source(), Source::Administrator);
    assert_eq!(
        output_rect(s, "headless-2"),
        Rect::new(0, -1080, 1920, 1080)
    );
    // Up across the shared edge.
    comp.state_mut().pointer_motion((100.0, -100.0), 1);
    assert_eq!(comp.state().pointer_position(), (100.0, -100.0));

    // A different second monitor: the user saved an arrangement for this pair.
    assert!(comp.state_mut().remove_output("headless-2"));
    let mut big = monitor(3, (5120, 2880));
    big.connector = "headless-2".into();
    comp.state_mut().add_output(big);
    let s = comp.state();
    assert_eq!(s.arrangement_source(), Source::User);
    let outputs = s.outputs();
    assert_eq!(outputs[0].geometry, Rect::new(2560, 0, 1920, 1080));
    assert_eq!(outputs[1].geometry, Rect::new(0, 0, 2560, 1440));
    assert_eq!((outputs[1].mode, outputs[1].scale), ((5120, 2880), 2.0));
    assert!(outputs[1].primary && !outputs[0].primary);
}

/// COMP-002: unplugging a monitor moves its windows to one that remains, and a monitor plugged
/// in again starts empty; no restart.
#[test]
fn comp_002_hotplug_moves_windows_off_a_removed_output() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    comp.state_mut().add_output(monitor(2, (2560, 1440)));
    comp.state_mut().pointer_motion((3000.0, 700.0), 1);
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(1920 + 880, 420, 800, 600)
    ));
    assert!(comp.state_mut().remove_output("headless-2"));
    // Same place relative to the output's top left, on the one that remains.
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(880, 420, 800, 600)
    ));
    let s = comp.state();
    assert_eq!(s.outputs().len(), 1);
    assert!(
        s.pointer_position().0 < 1920.0,
        "the pointer is on an output"
    );
    assert!(!comp.state_mut().remove_output("headless-2"));

    comp.state_mut().add_output(monitor(2, (2560, 1440)));
    assert_eq!(comp.state().outputs().len(), 2);
    assert_eq!(
        window(comp.state(), "org.stormdesk.A")
            .unwrap()
            .output
            .as_deref(),
        Some("headless-1")
    );
    a.finish();
}

/// COMP-027-a: Super+P goes through the ways to use a laptop's screen and another; windows are always on
/// one that is used, and every monitor is used again when one goes.
#[test]
fn comp_027_super_p_uses_the_monitors_in_turn() {
    let mut comp = Headless::without_outputs().unwrap();
    let laptop = |scale| Monitor {
        connector: "eDP-1".into(),
        scale,
        ..monitor(1, (1800, 1200))
    };
    comp.state_mut().add_output(laptop(2.0));
    comp.state_mut().add_output(monitor(2, (1920, 1080)));
    comp.state_mut().pointer_motion((1000.0, 500.0), 1);
    let a = start(&mut comp, toplevel("org.stormdesk.A", 300, 200));
    let there = |s: &State| window(s, "org.stormdesk.A").is_some();
    assert!(comp.run_until(LIMIT, there).unwrap());
    let on = |s: &State| window(s, "org.stormdesk.A").unwrap().output;
    assert_eq!(on(comp.state()).as_deref(), Some("headless-2"));
    let press = |comp: &mut Headless| {
        let s = comp.state_mut();
        for (key, down) in [
            (KEY_LEFTMETA, true),
            (KEY_P, true),
            (KEY_P, false),
            (KEY_LEFTMETA, false),
        ] {
            s.key(key, down, 1);
        }
        settle(comp);
    };
    let used = |s: &State| -> Vec<String> { s.outputs().into_iter().map(|o| o.name).collect() };

    press(&mut comp);
    let s = comp.state();
    assert_eq!(s.screens(), Screens::Mirror);
    assert_eq!(used(s), ["eDP-1"]);
    assert_eq!(
        s.mirrored_on("headless-2"),
        Some(("eDP-1".into(), (900, 600)))
    );
    assert_eq!(s.mirrored_on("eDP-1"), None);
    assert_eq!(on(s).as_deref(), Some("eDP-1"));
    // COMP-027-d: the desktop says so for a moment.
    let says = |s: &State| {
        s.scene("eDP-1").into_iter().find_map(|i| match i {
            SceneItem::Sign { sign, at } => Some((sign.label, (at.x, at.y))),
            _ => None,
        })
    };
    assert_eq!(says(s), Some(("Mirrored", (290, 264))));
    assert!(comp.run_until(LIMIT, |s| says(s).is_none()).unwrap());

    press(&mut comp);
    let s = comp.state();
    assert_eq!(s.screens(), Screens::External);
    assert_eq!(used(s), ["headless-2"]);
    assert_eq!(output_rect(s, "headless-2"), Rect::new(0, 0, 1920, 1080));
    assert_eq!(on(s).as_deref(), Some("headless-2"));
    assert_eq!(s.mirrored_on("eDP-1"), None, "it is dark");

    press(&mut comp);
    assert_eq!(used(comp.state()), ["eDP-1"]);
    press(&mut comp);
    let s = comp.state();
    assert_eq!(s.screens(), Screens::Extend);
    assert_eq!(used(s), ["eDP-1", "headless-2"], "in the order they came");
    assert_eq!(output_rect(s, "headless-2"), Rect::new(900, 0, 1920, 1080));

    // Only the other one, and it is unplugged: the machine's own is used again.
    press(&mut comp);
    press(&mut comp);
    assert_eq!(used(comp.state()), ["headless-2"]);
    assert!(comp.state_mut().remove_output("headless-2"));
    settle(&mut comp);
    assert_eq!(used(comp.state()), ["eDP-1"]);
    assert_eq!(on(comp.state()).as_deref(), Some("eDP-1"));

    // COMP-027-c: plugged in again, they are used as they were; another one is not known.
    comp.state_mut().add_output(monitor(2, (1920, 1080)));
    settle(&mut comp);
    assert_eq!(used(comp.state()), ["headless-2"]);
    assert!(comp.state_mut().remove_output("headless-2"));
    comp.state_mut().add_output(monitor(3, (1920, 1080)));
    settle(&mut comp);
    assert_eq!(used(comp.state()), ["eDP-1", "headless-3"]);
    a.finish();
}

/// COMP-027-c: what is chosen with the keyboard is in the user's file, with what was there.
#[test]
fn comp_027_c_the_choice_is_saved() {
    let dir = std::env::temp_dir().join(format!("stormdesk-screens-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("displays.toml");
    let old = "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"X-1\"\nx = 0\ny = 0\n";
    std::fs::write(&file, old).unwrap();
    let start = || {
        let mut comp = Headless::without_outputs().unwrap();
        comp.watch_arrangements(
            Some(file.clone()),
            dir.join("admin.toml"),
            Duration::from_millis(50),
        )
        .unwrap();
        comp.state_mut().add_output(monitor(1, (1920, 1080)));
        comp.state_mut().add_output(monitor(2, (1920, 1080)));
        comp
    };
    let mut comp = start();
    assert_eq!(comp.state().screens(), Screens::Extend);
    for (key, down) in [(KEY_LEFTMETA, true), (KEY_P, true), (KEY_P, false)] {
        comp.state_mut().key(key, down, 1);
    }
    assert_eq!(comp.state().screens(), Screens::Mirror);
    let saved = ArrangementFile::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((saved.arrangement.len(), saved.screens.len()), (1, 1));
    drop(comp);
    // The next session has it from the file, and follows a change there.
    let mut comp = start();
    assert_eq!(comp.state().screens(), Screens::Mirror);
    std::fs::write(&file, old).unwrap();
    assert!(
        comp.run_until(LIMIT, |s| s.screens() == Screens::Extend)
            .unwrap()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// #7: a window left partly outside every output when its output's logical size shrinks (a
/// larger scale) is brought back onto it.
#[test]
fn a_scale_change_brings_windows_back_onto_the_output() {
    let mut comp = Headless::new((1280, 800)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 300, 200));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(490, 300, 300, 200)
    ));
    super_drag(&mut comp, (500.0, 310.0), (900.0, 550.0));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(890, 540, 300, 200)
    ));
    comp.state_mut().set_output_scale(1.5);
    // 1280×800 at 1.5 is 854×534 logical; the layer map rounds the usable area to 853×533.
    assert_eq!(
        comp.state().outputs()[0].geometry,
        Rect::new(0, 0, 854, 534)
    );
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(553, 333, 300, 200)
    ));
    a.finish();
}

/// COMP-002, COMP-010: each output has its own usable area. The bar the compositor placed is on
/// the primary and follows it; a window maximized on a large output (8K at scale 2) fills that
/// output's usable area.
#[test]
fn usable_areas_per_output_and_the_bar_follows_the_primary() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let bar = start(&mut comp, Role::BottomBar { height: 40 });
    assert!(
        comp.run_until(LIMIT, |s| s.usable_area() == Rect::new(0, 0, 1920, 1040))
            .unwrap()
    );
    let mut eight_k = monitor(2, (7680, 4320));
    eight_k.scale = 2.0;
    comp.state_mut().add_output(eight_k);
    let s = comp.state();
    assert_eq!(output_rect(s, "headless-2"), Rect::new(1920, 0, 3840, 2160));
    assert_eq!(
        s.usable_area_of("headless-2"),
        Some(Rect::new(1920, 0, 3840, 2160))
    );
    assert_eq!(
        s.usable_area_of("headless-1"),
        Some(Rect::new(0, 0, 1920, 1040))
    );

    comp.state_mut().pointer_motion((3000.0, 1000.0), 1);
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(1920 + 1520, 780, 800, 600)
    ));
    a.request(&mut comp, Cmd::Maximize);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(1920, 0, 3840, 2160)
    ));

    // The 8K monitor becomes primary: the bar goes there, and the maximized window on it shrinks
    // to the space the bar leaves.
    let user = ArrangementFile::parse(
        r#"
        [[arrangement]]
        [[arrangement.monitor]]
        connector = "headless-1"
        x = 0
        y = 0
        [[arrangement.monitor]]
        connector = "headless-2"
        x = 1920
        y = 0
        primary = true
        "#,
    )
    .unwrap();
    comp.state_mut()
        .set_arrangements(user.arrangement, Vec::new());
    assert!(
        comp.run_until(LIMIT, |s| {
            s.usable_area_of("headless-2") == Some(Rect::new(1920, 0, 3840, 2120))
                && s.usable_area_of("headless-1") == Some(Rect::new(0, 0, 1920, 1080))
        })
        .unwrap(),
        "{:?}",
        comp.state().outputs()
    );
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(1920, 0, 3840, 2120)
    ));
    a.finish();
    bar.finish();
}

/// The window list's view of the compositor's windows.
fn feed(state: &State) -> (Vec<ShellWindow>, Option<WindowId>) {
    match state.shell_windows() {
        CompositorToShell::Windows { windows, focused } => (windows, focused),
        other => panic!("not a window feed: {other:?}"),
    }
}

/// WLIST-006 (#22): an activation request without a good token does not move focus; it marks the
/// window urgent until it is focused.
#[test]
fn wlist_006_activation_without_good_token_is_urgent() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    let (a_id, b_id) = (id(&comp, "org.stormdesk.A"), id(&comp, "org.stormdesk.B"));
    click(&mut comp, (1380.0, 860.0));
    b.wait(&mut comp, |r| matches!(r, Report::Pressed));
    assert_eq!(comp.state().focused(), Some(b_id));

    let token = a.token(&mut comp, Cmd::RequestTokenWithoutSerial);
    a.request(&mut comp, Cmd::Activate(token));
    assert_eq!(
        comp.state().focused(),
        Some(b_id),
        "no good token, no focus"
    );
    assert!(comp.state().urgent(a_id));
    let (windows, _) = feed(comp.state());
    assert!(windows.iter().any(|w| w.id == WindowId(a_id) && w.urgent));
    assert!(!comp.state().urgent(b_id));

    // A garbage token is not a request with one: nothing happens to A or B.
    b.request(&mut comp, Cmd::Activate("no-such-token".into()));
    assert!(!comp.state().urgent(b_id));

    click(&mut comp, (570.0, 250.0));
    assert_eq!(comp.state().focused(), Some(a_id));
    assert!(!comp.state().urgent(a_id), "focus did not end the urgency");
    a.finish();
    b.finish();
}

/// The shell's window list (#21, ADR-0006): it gets every window, minimized ones too, as they
/// change, and its requests activate, minimize and close them.
#[test]
fn window_list_feed_and_requests() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let dir = std::env::temp_dir().join(format!("sd-feed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("c.sock");
    comp.serve_ipc(&path).unwrap();
    comp.allow_peer(std::process::id());
    let mut shell = UnixStream::connect(&path).unwrap();
    write_frame(
        &mut shell,
        &ShellToCompositor::Hello {
            proto_version: PROTO_VERSION,
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let mut reader = shell.try_clone().unwrap();
    std::thread::spawn(move || {
        while let Ok(m) = read_frame::<_, CompositorToShell>(&mut reader) {
            if tx.send(m).is_err() {
                return;
            }
        }
    });
    let mut last = None;
    let mut until = |comp: &mut Headless,
                     want: &dyn Fn(&[ShellWindow], Option<WindowId>) -> bool| {
        let end = std::time::Instant::now() + LIMIT;
        loop {
            while let Ok(m) = rx.try_recv() {
                if let CompositorToShell::Windows { windows, focused } = m {
                    last = Some((windows, focused));
                }
            }
            if let Some((w, f)) = &last
                && want(w, *f)
            {
                return;
            }
            assert!(
                std::time::Instant::now() < end,
                "the feed never showed it: {last:?}"
            );
            comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    };
    until(&mut comp, &|w, _| w.is_empty());

    let (a, b) = two_windows(&mut comp);
    let (a_id, b_id) = (
        WindowId(id(&comp, "org.stormdesk.A")),
        WindowId(id(&comp, "org.stormdesk.B")),
    );
    until(&mut comp, &|w, f| {
        w.len() == 2
            && w[0].id == a_id
            && w[0].app_id == "org.stormdesk.A"
            && w[0].title == "org.stormdesk.A"
            && f.is_none()
    });

    write_frame(
        &mut shell,
        &ShellToCompositor::ActivateWindow { window: a_id },
    )
    .unwrap();
    until(&mut comp, &|_, f| f == Some(a_id));
    write_frame(
        &mut shell,
        &ShellToCompositor::MinimizeWindow { window: a_id },
    )
    .unwrap();
    until(&mut comp, &|w, f| w[0].minimized && f.is_none());
    assert!(window(comp.state(), "org.stormdesk.A").is_none());
    write_frame(
        &mut shell,
        &ShellToCompositor::ActivateWindow { window: a_id },
    )
    .unwrap();
    until(&mut comp, &|w, f| !w[0].minimized && f == Some(a_id));

    write_frame(&mut shell, &ShellToCompositor::CloseWindow { window: b_id }).unwrap();
    b.wait(&mut comp, |r| matches!(r, Report::CloseRequested));
    b.finish();
    until(&mut comp, &|w, _| w.len() == 1);
    a.finish();
}

/// Press Super+Alt+P and let go.
fn super_alt_p(comp: &mut Headless) {
    let s = comp.state_mut();
    s.key(KEY_LEFTMETA, true, 1);
    s.key(KEY_LEFTALT, true, 2);
    s.key(KEY_P, true, 3);
    s.key(KEY_P, false, 4);
    s.key(KEY_LEFTALT, false, 5);
    s.key(KEY_LEFTMETA, false, 6);
    settle(comp);
}

/// PANEL-009 (#23): Super+Alt+P gives the panel the keyboard; when the panel lets go, the window
/// that had it gets it back. The window list still counts that window as focused meanwhile.
#[test]
fn panel_009_super_alt_p_gives_the_panel_the_keyboard() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let bar = start(&mut comp, Role::BottomBar { height: 40 });
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    let a_id = id(&comp, "org.stormdesk.A");
    let r = window(comp.state(), "org.stormdesk.A").unwrap().geometry;
    click(&mut comp, (f64::from(r.x + 10), f64::from(r.y + 10)));
    assert_eq!(comp.state().focused(), Some(a_id));

    // A bar that takes no keyboard is not the panel: nothing happens.
    super_alt_p(&mut comp);
    assert_eq!(comp.state().keyboard_layer(), None);
    assert_eq!(comp.state().focused(), Some(a_id));
    bar.finish();

    let panel = start(&mut comp, Role::Panel { height: 40 });
    assert!(
        comp.run_until(LIMIT, |s| s
            .layers()
            .iter()
            .any(|l| l.namespace == PANEL_NAMESPACE && l.buffer.is_some()))
            .unwrap()
    );
    super_alt_p(&mut comp);
    assert_eq!(
        comp.state().keyboard_layer().as_deref(),
        Some(PANEL_NAMESPACE)
    );
    assert_eq!(comp.state().focused(), None);
    assert!(!window(comp.state(), "org.stormdesk.A").unwrap().focused);
    assert_eq!(feed(comp.state()).1, Some(WindowId(a_id)));

    panel.request(&mut comp, Cmd::Keyboard(KeyboardInteractivity::None));
    assert_eq!(comp.state().keyboard_layer(), None);
    assert_eq!(
        comp.state().focused(),
        Some(a_id),
        "focus did not come back"
    );

    // A surface that asks for all of the keyboard gets it once shown, and gives it back.
    panel.request(&mut comp, Cmd::Keyboard(KeyboardInteractivity::Exclusive));
    assert_eq!(
        comp.state().keyboard_layer().as_deref(),
        Some(PANEL_NAMESPACE)
    );
    panel.finish();
    assert!(
        comp.run_until(LIMIT, |s| s.focused() == Some(a_id))
            .unwrap(),
        "focus did not come back when the surface went"
    );
    a.finish();
}

/// COMP-023-a: a fullscreen window covers its output and the panel, and goes back.
#[test]
fn comp_023_a_fullscreen() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let panel = start(&mut comp, Role::Panel { height: 40 });
    assert!(
        comp.run_until(LIMIT, |s| !s.layers().is_empty()).unwrap(),
        "the panel maps"
    );
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    settle(&mut comp);
    let before = window(comp.state(), "org.stormdesk.A").unwrap().geometry;

    a.request(&mut comp, Cmd::Fullscreen);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1080)
    ));
    a.pressed_since();
    click(&mut comp, (600.0, 1070.0));
    a.wait(&mut comp, |r| matches!(r, Report::Pressed));
    assert!(!panel.pressed_since(), "the panel is under it");
    // Super+Down does not take it out of fullscreen's size.
    super_key(&mut comp, KEY_DOWN);
    assert!(geometry_is(
        &mut comp,
        "org.stormdesk.A",
        Rect::new(0, 0, 1920, 1080)
    ));

    a.request(&mut comp, Cmd::Unfullscreen);
    assert!(geometry_is(&mut comp, "org.stormdesk.A", before));
    click(&mut comp, (600.0, 1070.0));
    panel.wait(&mut comp, |r| matches!(r, Report::Pressed));
    a.finish();
    panel.finish();
}

/// COMP-023-b: windows that asked to be fullscreen or maximized before there was a monitor, as the
/// greeter does where the display's driver comes late, fill the one that comes, and the next.
#[test]
fn comp_023_b_fullscreen_before_a_monitor() {
    for cmd in [Cmd::Fullscreen, Cmd::Maximize] {
        let mut comp = Headless::without_outputs().unwrap();
        let a = start(&mut comp, toplevel("org.stormdesk.A", 1280, 800));
        assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
        a.request(&mut comp, cmd);
        settle(&mut comp);
        for (n, size) in [(1, (1024, 768)), (2, (1920, 1080))] {
            let monitor = monitor(n, size);
            let connector = monitor.connector.clone();
            comp.state_mut().add_output(monitor);
            assert!(
                geometry_is(
                    &mut comp,
                    "org.stormdesk.A",
                    Rect::new(0, 0, size.0, size.1)
                ),
                "on {connector}: {:?}",
                window(comp.state(), "org.stormdesk.A").unwrap().geometry
            );
            comp.state_mut().remove_output(&connector);
        }
        a.finish();
    }
}

/// COMP-005: a program started from the shell takes focus with the token the shell was given.
#[test]
fn comp_005_launch_token() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    let s = comp.state_mut();
    assert!(s.shell_request(&ShellToCompositor::RequestLaunchToken));
    let Some(CompositorToShell::LaunchToken { token }) = s.take_to_shell().pop() else {
        panic!("no token");
    };
    b.request(&mut comp, Cmd::Activate(token.clone()));
    assert_eq!(comp.state().focused(), Some(id(&comp, "org.stormdesk.B")));
    // It is good once.
    a.request(&mut comp, Cmd::Activate(token));
    assert_eq!(comp.state().focused(), Some(id(&comp, "org.stormdesk.B")));
    a.finish();
    b.finish();
}

/// SESS-004-a, SESS-004-b: logging out waits for the windows, says which stay, and can be forced.
#[test]
fn sess_004_logging_out() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    let b_id = id(&comp, "org.stormdesk.B");
    let log_out = |force| ShellToCompositor::LogOut {
        force,
        after: After::ShutDown,
    };
    let now = std::time::Instant::now();
    comp.state_mut().shell_request(&log_out(false));
    a.finish();
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    // B does not close by itself.
    comp.state_mut().check_logout(now);
    assert!(comp.state_mut().take_to_shell().is_empty());
    let late = std::time::Instant::now() + LOGOUT_GRACE;
    comp.state_mut().check_logout(late);
    comp.state_mut().check_logout(late);
    let told = comp.state_mut().take_to_shell();
    assert!(
        matches!(&told[..], [CompositorToShell::LogOutBlocked { windows }] if windows[..] == [WindowId(b_id)]),
        "{told:?}"
    );
    assert!(!comp.state().logged_out());
    // The shell ends, and its list with it: nothing is left waiting. Then once more.
    comp.state_mut().shell_ended();
    comp.state_mut().check_logout(late);
    assert!(comp.state_mut().take_to_shell().is_empty());
    comp.state_mut().shell_request(&log_out(false));
    // Staying, then closing the last window, does not log out.
    comp.state_mut()
        .shell_request(&ShellToCompositor::CancelLogOut);
    b.finish();
    assert!(comp.run_until(LIMIT, |s| s.windows().is_empty()).unwrap());
    assert!(!comp.state().logged_out());
    comp.state_mut().shell_request(&log_out(false));
    assert_eq!(comp.state().after(), After::LogIn, "not ended yet");
    comp.state_mut().check_logout(late);
    assert!(comp.state().logged_out(), "nothing is open");
    // SESS-005: and what was asked for follows.
    assert_eq!(comp.state().after(), After::ShutDown);
}

/// SESS-004-b: "Log out anyway" ends the session with a window open.
#[test]
fn sess_004_log_out_anyway() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let (a, b) = two_windows(&mut comp);
    comp.state_mut().shell_request(&ShellToCompositor::LogOut {
        force: true,
        after: After::LogIn,
    });
    assert!(comp.state().logged_out());
    assert_eq!(comp.state().windows().len(), 2);
    a.finish();
    b.finish();
}

/// COMP-028-a: Ctrl alone shows where the pointer is, where the user chose that; Ctrl with a key or a
/// click does not.
#[test]
fn comp_028_a_ctrl_alone_shows_the_pointer() {
    use stormdesk_compositor::state::codes::{BTN_LEFT, KEY_LEFTCTRL, KEY_P};
    use stormdesk_proto::ipc::Pointing;

    let mut comp = Headless::new((800, 600)).unwrap();
    let ring = |s: &State| {
        s.scene("headless-1").into_iter().find_map(|i| match i {
            SceneItem::Ring { at } => Some((at.x, at.y)),
            _ => None,
        })
    };
    let ctrl_alone = |s: &mut State| {
        s.key(KEY_LEFTCTRL, true, 1);
        s.key(KEY_LEFTCTRL, false, 2);
    };
    let s = comp.state_mut();
    s.pointer_motion((300.0, 200.0), 0);
    ctrl_alone(s);
    assert_eq!(ring(s), None, "not chosen");
    let chosen = Pointing {
        find_with_ctrl: true,
        ..Pointing::default()
    };
    assert!(s.shell_request(&ShellToCompositor::SetPointing(chosen)));
    s.key(KEY_LEFTCTRL, true, 3);
    s.key(KEY_P, true, 4);
    s.key(KEY_P, false, 5);
    s.key(KEY_LEFTCTRL, false, 6);
    assert_eq!(ring(s), None, "a shortcut");
    s.key(KEY_LEFTCTRL, true, 7);
    s.pointer_button(BTN_LEFT, true, 8);
    s.pointer_button(BTN_LEFT, false, 9);
    s.key(KEY_LEFTCTRL, false, 10);
    assert_eq!(ring(s), None, "a click");
    ctrl_alone(s);
    assert_eq!(ring(s), Some((300.0, 200.0)));
    assert!(comp.run_until(LIMIT, |s| ring(s).is_none()).unwrap());
}

/// MENU-001-b: Super alone asks the shell for the menu; with another key or a click it does not.
#[test]
fn menu_001_b_super_alone_asks_for_the_menu() {
    use stormdesk_compositor::state::codes::{BTN_LEFT, KEY_LEFTMETA, KEY_RIGHTMETA, KEY_UP};
    use stormdesk_proto::ipc::HotCornerAction;

    let mut comp = Headless::new((800, 600)).unwrap();
    let s = comp.state_mut();
    let menu = [CompositorToShell::HotCorner {
        action: HotCornerAction::OpenMenu,
    }];
    for code in [KEY_LEFTMETA, KEY_RIGHTMETA] {
        s.key(code, true, 1);
        assert!(s.take_to_shell().is_empty(), "not before it is let go");
        s.key(code, false, 2);
        assert_eq!(s.take_to_shell(), menu);
    }
    s.key(KEY_LEFTMETA, true, 3);
    s.key(KEY_UP, true, 4);
    s.key(KEY_UP, false, 5);
    s.key(KEY_LEFTMETA, false, 6);
    s.key(KEY_LEFTMETA, true, 7);
    s.pointer_button(BTN_LEFT, true, 8);
    s.pointer_button(BTN_LEFT, false, 9);
    s.key(KEY_LEFTMETA, false, 10);
    assert!(s.take_to_shell().is_empty());
}
