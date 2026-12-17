//! #7 (COMP-002, COMP-019): a Slint window on stormdesk-platform follows the scale of the output
//! it is on. Dragged from a scale-1 output to a scale-2 one it draws twice the pixels at the same
//! logical size; when that output is unplugged it comes back and draws at 1 again. A process of
//! its own: Slint takes one platform per process.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use stormdesk_compositor::arrangement::Monitor;
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::state::State;
use stormdesk_compositor::state::codes::{BTN_LEFT, KEY_LEFTMETA};
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);
const APP_ID: &str = "outputs-test";

slint::slint! {
    #[edition = "1.19"]
    export component ScaleWindow inherits Window {
        title: "outputs test";
        no-frame: true;
        preferred-width: 200px;
        preferred-height: 100px;
        background: #336699;
    }
}

/// The test window's buffer in pixels, the size it is shown at, and its output.
type Seen = ((i32, i32), (i32, i32), String);

fn seen(s: &State) -> Option<Seen> {
    let w = s
        .windows()
        .into_iter()
        .find(|w| w.app_id.as_deref() == Some(APP_ID))?;
    Some((w.buffer_pixels?, w.surface_size?, w.output?))
}

#[test]
fn a_window_follows_its_outputs_scale() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    comp.state_mut().add_output(Monitor {
        connector: "headless-2".into(),
        make: "stormdesk".into(),
        model: "headless".into(),
        serial: "2".into(),
        modes: vec![(3840, 2160).into()],
        scale: 2.0,
    });
    let stream = comp.connect().unwrap();
    let (quit_tx, quit_rx) = channel();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        quit_tx
            .send(stormdesk_platform::install(conn, APP_ID).unwrap())
            .unwrap();
        let w = ScaleWindow::new().unwrap();
        w.run().unwrap();
    });
    let end = Instant::now() + LIMIT;
    let quit = loop {
        if let Ok(q) = quit_rx.try_recv() {
            break q;
        }
        assert!(
            Instant::now() < end && !client.is_finished(),
            "the platform installs"
        );
        comp.dispatch(Duration::from_millis(10)).unwrap();
    };

    // On the first output, at scale 1.
    let at_one = |s: &State| {
        seen(s).is_some_and(|(px, size, out)| {
            px == (200, 100) && size == (200, 100) && out == "headless-1"
        })
    };
    assert!(
        comp.run_until(LIMIT, at_one).unwrap(),
        "{:?}",
        comp.state().windows()
    );
    let g = comp
        .state()
        .windows()
        .into_iter()
        .find(|w| w.app_id.as_deref() == Some(APP_ID))
        .unwrap()
        .geometry;

    // Super+drag it onto the second output, at scale 2: twice the pixels, the same size.
    let from = (f64::from(g.x) + 50.0, f64::from(g.y) + 50.0);
    let to = (from.0 + 1920.0, from.1);
    let s = comp.state_mut();
    s.key(KEY_LEFTMETA, true, 1);
    s.pointer_motion(from, 2);
    s.pointer_button(BTN_LEFT, true, 3);
    assert!(comp.run_until(LIMIT, |s| s.grabbing()).unwrap());
    let s = comp.state_mut();
    s.pointer_motion(to, 4);
    s.pointer_button(BTN_LEFT, false, 5);
    s.key(KEY_LEFTMETA, false, 6);
    assert!(
        comp.run_until(LIMIT, |s| seen(s).is_some_and(|(px, size, out)| {
            px == (400, 200) && size == (200, 100) && out == "headless-2"
        }))
        .unwrap(),
        "{:?}",
        comp.state().windows()
    );

    // Unplugged: back on the first output, at 1.
    assert!(comp.state_mut().remove_output("headless-2"));
    assert!(
        comp.run_until(LIMIT, at_one).unwrap(),
        "{:?}",
        comp.state().windows()
    );

    quit.quit();
    while !client.is_finished() {
        assert!(Instant::now() < end + LIMIT, "the client's thread ends");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    client.join().unwrap();
}
