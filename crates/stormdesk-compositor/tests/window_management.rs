//! COMP-005..010: focus, stacking, move, resize, maximize and minimize, driven
//! through the headless compositor with real Wayland clients. The test feeds the compositor input
//! (`State::pointer_motion`, `pointer_button`, `key`) as a backend would; the clients act as an
//! application with its own title bar would: they ask to move, maximize or minimize, and draw at
//! whatever size they are configured to. COMP-009-a kills the shell the compositor launched
//! while windows are open.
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
    Anchor, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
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
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::policy::Rect;
use stormdesk_compositor::state::codes::{BTN_LEFT, BTN_RIGHT, KEY_DOWN, KEY_LEFTMETA, KEY_UP};
use stormdesk_compositor::state::{State, WindowInfo};
use stormdesk_proto::ipc::{CompositorToShell, ShellToCompositor, read_frame, write_frame};
use stormdesk_proto::{COMPOSITOR_SOCKET_ENV, PROTO_VERSION};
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
    OnPress(OnPress),
    /// Ask to move with the serial of the last press it was sent.
    Move,
    /// Ask for an activation token with the serial of the last press it was sent.
    RequestToken,
    /// Ask for an activation token with no serial.
    RequestTokenWithoutSerial,
    Activate(String),
}

#[derive(Debug)]
enum Report {
    Pressed,
    Token(String),
    /// A request was sent and flushed.
    Sent,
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
        }
        let _ = self.reports.send(Report::Sent);
    }
}

#[derive(Debug, Clone)]
enum Role {
    Toplevel { app_id: String, size: (u32, u32) },
    BottomBar { height: u32 },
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
                let window = xdg.create_window(wl_surface, WindowDecorations::ServerDefault, &qh);
                window.set_app_id(app_id.clone());
                window.set_title(app_id.clone());
                window.commit();
                xdg_global = Some(xdg);
                (Surface::Window(window), *size)
            }
            Role::BottomBar { height } => {
                let shell = LayerShell::bind(&globals, &qh).unwrap();
                let layer = shell.create_layer_surface(
                    &qh,
                    wl_surface,
                    Layer::Top,
                    Some("test-bar".to_string()),
                    None,
                );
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
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {}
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
