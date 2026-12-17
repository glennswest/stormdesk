//! COMP-001: the nested backend, run inside a headless compositor that stands in for the host
//! session. A client of the nested compositor draws a window; it shows up in the host's window,
//! gets frame callbacks, and the host's pointer and keyboard reach it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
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
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::nested::{APP_ID, Nested};
use stormdesk_proto::ipc::CompositorToShell;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

const LIMIT: Duration = Duration::from_secs(20);
const RED: u32 = 0xffff_0000;
const BTN_LEFT: u32 = 0x110;
const KEY_A: u32 = 30;

#[derive(Debug, PartialEq)]
enum Report {
    Frame,
    Key(u32),
}

struct Client {
    registry: RegistryState,
    seats: SeatState,
    outputs: OutputState,
    shm: Shm,
    pool: SlotPool,
    window: Window,
    drawn: bool,
    tx: Sender<Report>,
}

impl Client {
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let (w, h) = (200, 100);
        let (buffer, canvas) = self
            .pool
            .create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)
            .unwrap();
        for px in canvas.as_chunks_mut::<4>().0 {
            *px = RED.to_le_bytes();
        }
        let surface = self.window.wl_surface();
        buffer.attach_to(surface).unwrap();
        surface.damage_buffer(0, 0, w, h);
        surface.frame(qh, surface.clone());
        self.window.commit();
    }
}

fn client(stream: std::os::unix::net::UnixStream, tx: Sender<Report>) {
    let conn = Connection::from_socket(stream).unwrap();
    let (globals, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).unwrap();
    let xdg = XdgShell::bind(&globals, &qh).unwrap();
    let shm = Shm::bind(&globals, &qh).unwrap();
    let pool = SlotPool::new(200 * 100 * 4 * 2, &shm).unwrap();
    let window = xdg.create_window(
        compositor.create_surface(&qh),
        WindowDecorations::RequestClient,
        &qh,
    );
    window.set_app_id("org.example.Red");
    window.commit();
    let mut c = Client {
        registry: RegistryState::new(&globals),
        seats: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        shm,
        pool,
        window,
        drawn: false,
        tx,
    };
    while queue.blocking_dispatch(&mut c).is_ok() {}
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
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        let _ = self.tx.send(Report::Frame);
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

impl OutputHandler for Client {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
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
        qh: &QueueHandle<Self>,
        _: &Window,
        _: WindowConfigure,
        _: u32,
    ) {
        if !self.drawn {
            self.drawn = true;
            self.draw(qh);
        }
    }
}

impl ShmHandler for Client {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for Client {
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
        if capability == Capability::Keyboard {
            seat.get_keyboard(qh, ());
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

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(
        c: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            let _ = c.tx.send(Report::Key(key));
        }
    }
}

impl ProvidesRegistryState for Client {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(Client);
delegate_output!(Client);
delegate_shm!(Client);
delegate_seat!(Client);
delegate_xdg_shell!(Client);
delegate_xdg_window!(Client);
delegate_registry!(Client);

/// What the test asks of the host, which runs on its own thread: the nested compositor's start
/// waits on the host's answers.
enum Ask {
    HasApp(&'static str, Sender<bool>),
    FindRed(Sender<Option<(i32, i32)>>),
    Motion((f64, f64), u32),
    Button(u32, bool, u32),
    Key(u32, bool, u32),
}

fn find_red(host: &Headless) -> Option<(i32, i32)> {
    let shot = host.state().screenshot();
    (0..shot.height)
        .step_by(4)
        .flat_map(|y| (0..shot.width).step_by(4).map(move |x| (x, y)))
        .find(|&(x, y)| shot.argb(x, y) == Some(RED))
}

/// A host compositor on a thread of its own; returns a client socket of it and the way to ask.
fn host() -> (std::os::unix::net::UnixStream, Sender<Ask>) {
    let (to_host, asks) = channel::<Ask>();
    let (stream_tx, stream_rx) = channel();
    std::thread::spawn(move || {
        let mut host = Headless::new((1280, 800)).unwrap();
        stream_tx.send(host.connect().unwrap()).unwrap();
        let start = Instant::now();
        loop {
            loop {
                match asks.try_recv() {
                    Ok(Ask::HasApp(app, reply)) => {
                        let shown = match host.state().shell_windows() {
                            CompositorToShell::Windows { windows, .. } => {
                                windows.iter().any(|w| w.app_id == app)
                            }
                            _ => false,
                        };
                        let _ = reply.send(shown);
                    }
                    Ok(Ask::FindRed(reply)) => {
                        let _ = reply.send(find_red(&host));
                    }
                    Ok(Ask::Motion(p, t)) => host.state_mut().pointer_motion(p, t),
                    Ok(Ask::Button(b, down, t)) => host.state_mut().pointer_button(b, down, t),
                    Ok(Ask::Key(k, down, t)) => host.state_mut().key(k, down, t),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            }
            // A session that shows its outputs tells clients of each frame.
            host.state().send_frames("headless-1", start.elapsed());
            host.dispatch(Duration::from_millis(2)).unwrap();
        }
    });
    (stream_rx.recv().unwrap(), to_host)
}

fn ask<T>(host: &Sender<Ask>, make: impl FnOnce(Sender<T>) -> Ask) -> T {
    let (tx, rx) = channel();
    host.send(make(tx)).unwrap();
    rx.recv().unwrap()
}

/// Pump the nested compositor until `done` holds.
fn pump(nested: &mut Nested, what: &str, mut done: impl FnMut(&mut Nested) -> bool) {
    let end = Instant::now() + LIMIT;
    while !done(nested) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        assert!(
            nested.dispatch(Duration::from_millis(2)).unwrap(),
            "the host closed"
        );
    }
}

fn wait_for(rx: &Receiver<Report>, nested: &mut Nested, want: Report) {
    let mut seen = false;
    pump(nested, &format!("{want:?}"), |_| {
        while let Ok(r) = rx.try_recv() {
            seen |= r == want;
        }
        seen
    });
}

#[test]
fn comp_001_nested_shows_its_output_and_takes_the_hosts_input() {
    let (stream, host) = host();
    let to_host = Connection::from_socket(stream).unwrap();
    let mut nested = Nested::new(Headless::new((640, 480)).unwrap(), to_host).unwrap();

    // The host shows one window for the nested compositor's output.
    pump(&mut nested, "the host window", |_| {
        ask(&host, |tx| Ask::HasApp(APP_ID, tx))
    });

    // A client of the nested compositor draws; its window appears inside the host's.
    let (tx, rx) = channel();
    let stream = nested.compositor_mut().connect().unwrap();
    let thread = std::thread::spawn(move || client(stream, tx));
    pump(&mut nested, "the client's red window on the host", |_| {
        ask(&host, Ask::FindRed).is_some()
    });
    // It is told when its frame went out, and so can draw the next.
    wait_for(&rx, &mut nested, Report::Frame);

    // The host's click on it reaches the nested compositor, which focuses it.
    let (x, y) = ask(&host, Ask::FindRed).unwrap();
    let at = (f64::from(x) + 10.0, f64::from(y) + 10.0);
    host.send(Ask::Motion(at, 1)).unwrap();
    host.send(Ask::Button(BTN_LEFT, true, 2)).unwrap();
    host.send(Ask::Button(BTN_LEFT, false, 3)).unwrap();
    pump(&mut nested, "the nested focus", |n| {
        n.compositor().state().focused().is_some()
    });

    // A key typed on the host reaches the focused client.
    host.send(Ask::Key(KEY_A, true, 4)).unwrap();
    host.send(Ask::Key(KEY_A, false, 5)).unwrap();
    wait_for(&rx, &mut nested, Report::Key(KEY_A));

    drop(nested);
    drop(host);
    let _ = thread.join();
}
