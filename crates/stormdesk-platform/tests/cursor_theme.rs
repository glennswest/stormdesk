//! #76: on a compositor without cursor-shape-v1, a Slint window's named cursor still shows, as an
//! image from the cursor theme or, without one, the platform's own arrow. A process of its own:
//! Slint takes one platform per process.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::state::PointerCursor;
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);
const APP_ID: &str = "cursor-theme-test";

slint::slint! {
    #[edition = "1.19"]
    export component CursorWindow inherits Window {
        title: "cursor test";
        no-frame: true;
        preferred-width: 200px;
        preferred-height: 100px;
        TouchArea { mouse-cursor: text; }
    }
}

#[test]
fn named_cursors_show_without_cursor_shape() {
    let mut comp = Headless::new((800, 600)).unwrap();
    comp.withdraw_cursor_shape();
    let stream = comp.connect().unwrap();
    let (quit_tx, quit_rx) = channel();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        quit_tx
            .send(stormdesk_platform::install(conn, APP_ID).unwrap())
            .unwrap();
        let w = CursorWindow::new().unwrap();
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

    let mapped = comp
        .run_until(LIMIT, |s| {
            s.windows()
                .iter()
                .any(|w| w.app_id.as_deref() == Some(APP_ID) && w.surface_size.is_some())
        })
        .unwrap();
    assert!(mapped, "the window maps: {:?}", comp.state().windows());
    let g = comp
        .state()
        .windows()
        .into_iter()
        .find(|w| w.app_id.as_deref() == Some(APP_ID))
        .unwrap()
        .geometry;

    // Before the pointer comes, the compositor shows its default by name.
    assert_eq!(
        comp.state().pointer_cursor(),
        PointerCursor::Named("default".into())
    );
    // Over the window the client sets its cursor: an image, as there is no shape to name.
    let at = (f64::from(g.x) + 100.0, f64::from(g.y) + 50.0);
    comp.state_mut().pointer_motion(at, 1);
    let shown = comp
        .run_until(
            LIMIT,
            |s| matches!(s.pointer_cursor(), PointerCursor::Image(Some((w, h))) if w > 0 && h > 0),
        )
        .unwrap();
    assert!(
        shown,
        "the text cursor shows as an image: {:?}",
        comp.state().pointer_cursor()
    );

    quit.quit();
    while !client.is_finished() {
        assert!(Instant::now() < end + LIMIT, "the client's thread ends");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    client.join().unwrap();
}
