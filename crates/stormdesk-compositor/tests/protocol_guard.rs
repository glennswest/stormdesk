//! #59: two requests that panic Smithay 0.7.0's handlers end with a protocol error for the client
//! that sent them, and the compositor goes on serving other clients. #88: a client that uses an
//! output which has just gone gets no error.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::raw::RawPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::subcompositor::SubcompositorState;
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    delegate_subcompositor, registry_handlers,
};
use stormdesk_compositor::arrangement::Monitor;
use stormdesk_compositor::headless::Headless;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_surface};
use wayland_client::{Connection, QueueHandle};

const LIMIT: Duration = Duration::from_secs(10);

/// What the misbehaving client sends.
#[derive(Debug, Clone, Copy)]
enum Bad {
    /// `wl_shm_pool.resize` to this size.
    PoolResize(i32),
    /// `wl_subsurface.place_above` (or below) with the subsurface itself as the sibling.
    PlaceSelf { above: bool },
}

struct Client {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    /// Its layer surface was closed.
    closed: bool,
}

/// What the client saw after its request: the protocol error's interface and code, if any.
type Outcome = Option<(String, u32)>;

fn run_client(stream: UnixStream, bad: Option<Bad>) -> Outcome {
    let conn = Connection::from_socket(stream).unwrap();
    let (globals, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).unwrap();
    let shm = Shm::bind(&globals, &qh).unwrap();
    let mut client = Client {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        shm,
        closed: false,
    };
    // Kept alive until the roundtrip has seen the compositor's answer.
    let mut _pool = None;
    let mut _surfaces = Vec::new();
    match bad {
        Some(Bad::PoolResize(size)) => {
            let pool = RawPool::new(4096, &client.shm).unwrap();
            pool.pool().resize(size);
            _pool = Some(pool);
        }
        Some(Bad::PlaceSelf { above }) => {
            let sub = SubcompositorState::bind(compositor.wl_compositor().clone(), &globals, &qh)
                .unwrap();
            let parent = compositor.create_surface(&qh);
            let (subsurface, child) = sub.create_subsurface(parent.clone(), &qh);
            if above {
                subsurface.place_above(&child);
            } else {
                subsurface.place_below(&child);
            }
            _surfaces.push((parent, subsurface, child));
        }
        None => {}
    }
    match queue.roundtrip(&mut client) {
        Ok(_) => None,
        Err(_) => conn.protocol_error().map(|e| (e.object_interface, e.code)),
    }
}

/// Run `bad` on a client of `comp`, dispatching the compositor until the client is done.
fn send(comp: &mut Headless, bad: Option<Bad>) -> Outcome {
    let stream = comp.connect().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run_client(stream, bad));
    });
    let end = Instant::now() + LIMIT;
    loop {
        if let Ok(outcome) = rx.try_recv() {
            return outcome;
        }
        assert!(Instant::now() < end, "the client got no answer");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
}

#[test]
fn non_positive_pool_resize_is_a_protocol_error() {
    let mut comp = Headless::new((640, 480)).unwrap();
    for size in [0, -1] {
        let got = send(&mut comp, Some(Bad::PoolResize(size)));
        // wl_shm.error.invalid_fd is 2.
        assert_eq!(got, Some(("wl_shm_pool".to_string(), 2)), "size {size}");
    }
    // A pool that grows is still fine, and other clients are still served.
    assert_eq!(send(&mut comp, Some(Bad::PoolResize(8192))), None);
    assert_eq!(send(&mut comp, None), None);
}

#[test]
fn placing_a_subsurface_relative_to_itself_is_a_protocol_error() {
    let mut comp = Headless::new((640, 480)).unwrap();
    for above in [true, false] {
        let got = send(&mut comp, Some(Bad::PlaceSelf { above }));
        // wl_subsurface.error.bad_surface is 0.
        assert_eq!(got, Some(("wl_subsurface".to_string(), 0)), "above {above}");
    }
    assert_eq!(send(&mut comp, None), None);
}

/// COMP-002-d.
#[test]
fn comp_002_d_an_output_that_has_just_gone_can_be_used() {
    let mut comp = Headless::new((640, 480)).unwrap();
    comp.state_mut().add_output(Monitor {
        connector: "second".into(),
        make: "stormdesk".into(),
        model: "headless".into(),
        serial: "2".into(),
        modes: vec![(640, 480).into()],
        scale: 1.0,
    });
    let stream = comp.connect().unwrap();
    let (told_tx, told) = mpsc::channel();
    let (gone, gone_rx) = mpsc::channel();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
        told_tx.send(()).unwrap();
        gone_rx.recv().unwrap();
        // It binds both outputs, as it has not read that the second went.
        let qh = queue.handle();
        let mut client = Client {
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            shm: Shm::bind(&globals, &qh).unwrap(),
            closed: false,
        };
        let outputs: Vec<_> = client.output_state.outputs().collect();
        assert_eq!(outputs.len(), 2);
        let compositor = CompositorState::bind(&globals, &qh).unwrap();
        let layers = LayerShell::bind(&globals, &qh).unwrap();
        let surface = layers.create_layer_surface(
            &qh,
            compositor.create_surface(&qh),
            Layer::Top,
            Some("late"),
            outputs.last(),
        );
        surface.set_size(10, 10);
        surface.commit();
        queue
            .roundtrip(&mut client)
            .map_err(|e| format!("{e}: {:?}", conn.protocol_error()))
            .map(|_| client.closed)
    });
    let end = Instant::now() + LIMIT;
    while told.try_recv().is_err() {
        assert!(Instant::now() < end, "the client got no globals");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    assert!(comp.state_mut().remove_output("second"));
    comp.dispatch(Duration::from_millis(10)).unwrap();
    gone.send(()).unwrap();
    while !client.is_finished() {
        assert!(Instant::now() < end, "the client got no answer");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    assert_eq!(client.join().unwrap(), Ok(true), "closed, without an error");
    assert!(comp.state().layers().is_empty());
    assert_eq!(send(&mut comp, None), None);
}

impl LayerShellHandler for Client {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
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

impl ShmHandler for Client {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Client {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

impl OutputHandler for Client {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

delegate_compositor!(Client);
delegate_layer!(Client);
delegate_output!(Client);
delegate_shm!(Client);
delegate_subcompositor!(Client);
delegate_registry!(Client);
