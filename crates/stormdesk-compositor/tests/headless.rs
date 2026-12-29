//! COMP-001: the headless compositor as a test harness. Real Wayland clients (smithay-client-toolkit)
//! connect over a socket pair, and the tests check what the compositor did with their surfaces.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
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
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    delegate_xdg_shell, delegate_xdg_window, registry_handlers,
};
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::policy::Rect;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};

const LIMIT: Duration = Duration::from_secs(10);

/// What a test client puts on screen.
#[derive(Debug, Clone)]
enum Role {
    /// An xdg toplevel of this size, filled with one colour.
    Toplevel { app_id: String, size: (u32, u32) },
    /// A layer surface anchored to the bottom edge, full width, with an exclusive zone.
    BottomBar {
        namespace: String,
        height: u32,
        exclusive: i32,
    },
}

enum Surface {
    Window(Window),
    Layer(LayerSurface),
}

struct Client {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    surface: Surface,
    role: Role,
    drawn: bool,
    // The shell globals must outlive the surfaces made from them.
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

    fn draw(&mut self, width: u32, height: u32) {
        let stride = width as i32 * 4;
        let (buffer, canvas) = self
            .pool
            .create_buffer(
                width as i32,
                height as i32,
                stride,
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
        self.drawn = true;
    }
}

/// Run a client for `role` on `stream` in a thread until `stop` is sent.
fn spawn_client(stream: UnixStream, role: Role, stop: mpsc::Receiver<()>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).unwrap();
        let shm = Shm::bind(&globals, &qh).unwrap();
        let wl_surface = compositor.create_surface(&qh);
        let (mut xdg_global, mut layer_global) = (None, None);
        let surface = match &role {
            Role::Toplevel { app_id, .. } => {
                let xdg = XdgShell::bind(&globals, &qh).unwrap();
                // These tests are of window policy on the client's own geometry: the client
                // does not use xdg-decoration, so the compositor draws no title bar (COMP-003).
                let window = xdg.create_window(wl_surface, WindowDecorations::ClientOnly, &qh);
                window.set_app_id(app_id.clone());
                window.set_title(app_id.clone());
                window.commit();
                xdg_global = Some(xdg);
                Surface::Window(window)
            }
            Role::BottomBar {
                namespace,
                height,
                exclusive,
            } => {
                let shell = LayerShell::bind(&globals, &qh).unwrap();
                let layer = shell.create_layer_surface(
                    &qh,
                    wl_surface,
                    Layer::Top,
                    Some(namespace.clone()),
                    None,
                );
                layer.set_anchor(Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
                layer.set_size(0, *height);
                layer.set_exclusive_zone(*exclusive);
                layer.commit();
                layer_global = Some(shell);
                Surface::Layer(layer)
            }
        };
        let mut client = Client {
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            pool: SlotPool::new(1920 * 64 * 4, &shm).unwrap(),
            shm,
            surface,
            role,
            drawn: false,
            _xdg: xdg_global,
            _layer_shell: layer_global,
        };
        while !client.drawn {
            queue.blocking_dispatch(&mut client).unwrap();
        }
        queue.roundtrip(&mut client).unwrap();
        // Keep the connection, and so the surface, until the test is done looking.
        // What it is asked meanwhile is answered.
        while stop.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Timeout) {
            if queue.roundtrip(&mut client).is_err() {
                break;
            }
        }
    })
}

struct Running {
    stop: mpsc::Sender<()>,
    thread: JoinHandle<()>,
}

impl Running {
    fn finish(self) {
        let _ = self.stop.send(());
        // Not waited for if it still runs: it may be waiting for this thread's compositor to answer.
        if self.thread.is_finished() {
            self.thread.join().unwrap();
        }
    }
}

fn start(comp: &mut Headless, role: Role) -> Running {
    let (stop, rx) = mpsc::channel();
    let thread = spawn_client(comp.connect().unwrap(), role, rx);
    Running { stop, thread }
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
        match (self.role.clone(), configure.new_size) {
            (Role::Toplevel { size: (w, h), .. }, _) if !self.drawn => self.draw(w, h),
            (Role::Toplevel { .. }, (Some(w), Some(h))) => self.draw(w.get(), h.get()),
            _ => {}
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
        if !self.drawn {
            let (w, h) = configure.new_size;
            self.draw(w.max(1), h.max(1));
        }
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

delegate_compositor!(Client);
delegate_output!(Client);
delegate_shm!(Client);
delegate_xdg_shell!(Client);
delegate_xdg_window!(Client);
delegate_layer!(Client);
delegate_registry!(Client);

fn toplevel(app_id: &str, w: u32, h: u32) -> Role {
    Role::Toplevel {
        app_id: app_id.into(),
        size: (w, h),
    }
}

/// COMP-004-a: an 800×600 window on an empty 1920×1080 output is centred.
#[test]
fn comp_004_a_new_window_is_centred() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let client = start(&mut comp, toplevel("org.stormdesk.Test", 800, 600));
    assert!(
        comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap(),
        "window never mapped"
    );
    let w = &comp.state().windows()[0];
    assert_eq!(w.geometry, Rect::new(560, 240, 800, 600));
    assert_eq!(w.app_id.as_deref(), Some("org.stormdesk.Test"));
    client.finish();
}

/// COMP-004-b: a window larger than the output is asked to fit it, and placed at its top left.
#[test]
fn comp_004_b_a_window_too_large_is_asked_to_fit() {
    let mut comp = Headless::new((900, 560)).unwrap();
    let client = start(&mut comp, toplevel("org.stormdesk.Test", 1000, 700));
    let fits = comp
        .run_until(LIMIT, |s| {
            s.windows()
                .first()
                .is_some_and(|w| w.geometry == Rect::new(0, 0, 900, 560))
        })
        .unwrap();
    assert!(fits, "{:?}", comp.state().windows());
    client.finish();
}

/// COMP-029-c: when the picture is turned, the output has its turned size and a window that is now too wide
/// is asked to fit it.
#[test]
fn comp_029_c_a_window_fits_the_turned_output() {
    use stormdesk_compositor::arrangement::ArrangementFile;
    const NAME: &str = "headless-1";

    let mut comp = Headless::new((1920, 1080)).unwrap();
    let client = start(&mut comp, toplevel("org.stormdesk.Test", 1600, 700));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    assert_eq!(
        comp.state().windows()[0].geometry,
        Rect::new(160, 190, 1600, 700)
    );
    let turned = ArrangementFile::parse(&format!(
        "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"{NAME}\"\nx = 0\ny = 0\nrotation = \"left\"\n"
    ))
    .unwrap();
    comp.state_mut()
        .set_arrangements(turned.arrangement, Vec::new());
    assert_eq!(
        comp.state().outputs()[0].geometry,
        Rect::new(0, 0, 1080, 1920)
    );
    let fits = comp
        .run_until(LIMIT, |s| {
            s.windows()
                .first()
                .is_some_and(|w| w.geometry == Rect::new(0, 190, 1080, 700))
        })
        .unwrap();
    assert!(fits, "{:?}", comp.state().windows());
    client.finish();
}

/// COMP-004: a second window of the same size cascades by 32 px.
#[test]
fn comp_004_second_window_cascades() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let a = start(&mut comp, toplevel("org.stormdesk.A", 800, 600));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    let b = start(&mut comp, toplevel("org.stormdesk.B", 800, 600));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 2).unwrap());
    let geos: Vec<Rect> = comp.state().windows().iter().map(|w| w.geometry).collect();
    assert!(geos.contains(&Rect::new(560, 240, 800, 600)));
    assert!(geos.contains(&Rect::new(592, 272, 800, 600)));
    a.finish();
    b.finish();
}

/// COMP-010 (usable area): a 40 px bottom bar with an exclusive zone takes 40 px off the bottom,
/// and a window opened after it is centred in what is left.
#[test]
fn exclusive_zone_shrinks_usable_area() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let bar = start(
        &mut comp,
        Role::BottomBar {
            namespace: "test-bar".into(),
            height: 40,
            exclusive: 40,
        },
    );
    assert!(
        comp.run_until(LIMIT, |s| s.layers().iter().any(|l| l.buffer.is_some()))
            .unwrap(),
        "layer surface never committed a buffer"
    );
    let layers = comp.state().layers();
    let l = &layers[0];
    assert_eq!(l.namespace, "test-bar");
    assert_eq!(l.geometry, Rect::new(0, 1040, 1920, 40));
    assert_eq!(l.exclusive_zone, 40);
    assert!(l.anchor.bottom && l.anchor.left && l.anchor.right && !l.anchor.top);
    let img = l.buffer.as_ref().unwrap();
    assert_eq!((img.width, img.height), (1920, 40));
    assert_eq!(img.argb(10, 10), Some(0xff20_4060));
    assert_eq!(comp.state().usable_area(), Rect::new(0, 0, 1920, 1040));

    let win = start(&mut comp, toplevel("org.stormdesk.Test", 800, 600));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    assert_eq!(
        comp.state().windows()[0].geometry,
        Rect::new(560, 220, 800, 600)
    );
    win.finish();
    bar.finish();
}

/// A client that goes away takes its windows with it.
#[test]
fn disconnect_unmaps() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let client = start(&mut comp, toplevel("org.stormdesk.Test", 320, 200));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    client.finish();
    assert!(
        comp.run_until(LIMIT, |s| s.windows().is_empty()).unwrap(),
        "window outlived client"
    );
}

#[test]
fn comp_001_the_scene_is_front_to_back() {
    use stormdesk_compositor::scene::SceneItem;

    let mut comp = Headless::new((1280, 720)).unwrap();
    let bar = start(
        &mut comp,
        Role::BottomBar {
            namespace: "scene-bar".into(),
            height: 40,
            exclusive: 40,
        },
    );
    assert!(
        comp.run_until(LIMIT, |s| s.layers().iter().any(|l| l.buffer.is_some()))
            .unwrap()
    );
    let window = start(&mut comp, toplevel("scene", 400, 300));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    comp.state_mut().pointer_motion((30.0, 20.0), 1);

    let geometry = comp.state().windows()[0].geometry;
    let scene = comp.state().scene("headless-1");
    let kinds: Vec<(i32, i32)> = scene
        .iter()
        .map(|i| match i {
            SceneItem::Cursor { at, .. } | SceneItem::Ring { at } => (at.x as i32, at.y as i32),
            SceneItem::Surface { at, .. }
            | SceneItem::Title { at, .. }
            | SceneItem::Sign { at, .. } => (at.x, at.y),
            SceneItem::Shadow { frame, .. } => (frame.x, frame.y),
            SceneItem::Background { .. } => (0, 0),
        })
        .collect();
    assert!(matches!(scene[0], SceneItem::Cursor { .. }), "{scene:?}");
    assert_eq!(
        kinds,
        [(30, 20), (0, 680), (geometry.x, geometry.y), (0, 0)],
        "the cursor, the bar above the windows, the window, the background"
    );
    assert!(comp.state().scene("no such output").is_empty());
    window.finish();
    bar.finish();
}

/// ADR-0012: what the CPU draws for a display is the scene, and only what changed is drawn again.
#[test]
fn comp_001_the_scene_is_drawn_without_a_gpu() {
    use stormdesk_compositor::display::compose::{Canvas, EMPTY};
    use stormdesk_compositor::render::Artwork;
    use stormdesk_theme::{Background, Variant};

    const NAME: &str = "headless-1";
    // Where nothing else is, a display shows the background and a screenshot one colour.
    let bare = |background: &Background, x: i32, y: i32| {
        let c = background.pixel(x as u32, y as u32);
        Some(0xff00_0000 | u32::from(c.0) << 16 | u32::from(c.1) << 8 | u32::from(c.2))
    };
    let background = Background::new(Variant::Light, (1280, 720));
    let mut comp = Headless::new((1280, 720)).unwrap();
    let bar = start(
        &mut comp,
        Role::BottomBar {
            namespace: "drawn-bar".into(),
            height: 40,
            exclusive: 40,
        },
    );
    assert!(
        comp.run_until(LIMIT, |s| s.layers().iter().any(|l| l.buffer.is_some()))
            .unwrap()
    );
    let window = start(&mut comp, toplevel("drawn", 400, 300));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    comp.state_mut().pointer_motion((100.0, 100.0), 1);

    let (mut canvas, mut art) = (Canvas::new((1280, 720)), Artwork::new());
    let first = canvas.draw(&mut art, comp.state(), NAME);
    assert_eq!(first.len(), 1);
    assert_eq!((first[0].size.w, first[0].size.h), (1280, 720));
    // The screenshot composes the same picture another way, without the pointer.
    let shot = comp.state().screenshot();
    let by_pointer = |x: i32, y: i32| (60..160).contains(&x) && (60..160).contains(&y);
    for y in 0..720 {
        for x in 0..1280 {
            if !by_pointer(x, y) {
                let want = match shot.argb(x, y) {
                    Some(EMPTY) => bare(&background, x, y),
                    other => other,
                };
                assert_eq!(canvas.pixel(x, y), want, "at {x}, {y}");
            }
        }
    }
    let pointer_near = |canvas: &Canvas, at: (i32, i32)| {
        (at.0..at.0 + 12)
            .any(|x| (at.1..at.1 + 12).any(|y| canvas.pixel(x, y) != bare(&background, x, y)))
    };
    assert!(pointer_near(&canvas, (100, 100)));

    assert!(canvas.draw(&mut art, comp.state(), NAME).is_empty());
    comp.state_mut().pointer_motion((200.0, 100.0), 2);
    let moved = canvas.draw(&mut art, comp.state(), NAME);
    assert!(
        !moved.is_empty() && moved.iter().all(|a| a.size.w <= 100 && a.size.h <= 100),
        "only around the pointer: {moved:?}"
    );
    assert!(!pointer_near(&canvas, (100, 100)) && pointer_near(&canvas, (200, 100)));

    // At another scale the whole picture is another.
    assert!(comp.state_mut().set_output_scale_of(NAME, 2.0));
    canvas.draw(&mut art, comp.state(), NAME);
    let g = comp.state().windows()[0].geometry;
    let middle = ((g.x + g.w / 2) * 2, (g.y + g.h / 2) * 2);
    assert_eq!(canvas.pixel(middle.0, middle.1), Some(0xff20_4060));

    window.finish();
    bar.finish();
    assert!(comp.run_until(LIMIT, |s| s.windows().is_empty()).unwrap());
    canvas.draw(&mut art, comp.state(), NAME);
    assert_eq!(
        canvas.pixel(middle.0, middle.1),
        bare(&background, middle.0, middle.1)
    );
}

#[test]
fn comp_001_windows_wait_for_a_monitor() {
    use stormdesk_compositor::arrangement::Monitor;

    let mut comp = Headless::without_outputs().unwrap();
    assert!(comp.state().outputs().is_empty());
    comp.state_mut().pointer_motion((5.0, 5.0), 1);
    let window = start(&mut comp, toplevel("early", 400, 300));
    assert!(comp.run_until(LIMIT, |s| s.windows().len() == 1).unwrap());
    comp.state_mut().add_output(Monitor {
        connector: "DP-1".into(),
        make: "Maker".into(),
        model: "Model".into(),
        serial: "1".into(),
        modes: vec![(1280, 720).into()],
        scale: 1.0,
    });
    let g = comp.state().windows()[0].geometry;
    assert!(
        g.x >= 0 && g.y >= 0 && g.x + g.w <= 1280 && g.y + g.h <= 720,
        "the window is on the monitor: {g:?}"
    );
    assert_eq!(comp.state().windows()[0].output.as_deref(), Some("DP-1"));
    window.finish();
}

#[test]
fn comp_021_ctrl_alt_f_keys_ask_for_a_virtual_terminal() {
    const KEY_LEFTCTRL: u32 = 29;
    const KEY_LEFTALT: u32 = 56;
    const KEY_F1: u32 = 59;
    const KEY_F12: u32 = 88;

    let mut comp = Headless::new((1280, 720)).unwrap();
    let state = comp.state_mut();
    let tap = |state: &mut stormdesk_compositor::state::State, code| {
        state.key(code, true, 1);
        state.key(code, false, 2);
    };
    tap(state, KEY_F1);
    assert_eq!(state.take_vt_request(), None, "F1 alone is the client's");
    state.key(KEY_LEFTCTRL, true, 3);
    state.key(KEY_LEFTALT, true, 4);
    tap(state, KEY_F1);
    assert_eq!(state.take_vt_request(), Some(1));
    assert_eq!(state.take_vt_request(), None, "asked once");
    tap(state, KEY_F12);
    assert_eq!(state.take_vt_request(), Some(12));
}
