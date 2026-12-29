//! The regular-window panel (the path without layer-shell) on stormdesk-platform (#65, ADR-0009),
//! against the headless compositor: it opens as a toplevel at its preferred size with its title,
//! and its event loop ends when asked. Slint takes one platform per process, so this file holds one
//! test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use stormdesk_compositor::headless::Headless;
use stormdesk_shell::panel::{self, PanelOptions};
use wayland_client::Connection;

const APP_ID: &str = "stormdesk-shell";
const LIMIT: Duration = Duration::from_secs(20);

#[test]
fn window_panel_on_the_platform() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let stream = comp.connect().unwrap();
    let (quit_tx, quit_rx) = channel();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        quit_tx
            .send(stormdesk_platform::install(conn, APP_ID).unwrap())
            .unwrap();
        let opts = PanelOptions {
            demo: true,
            ..PanelOptions::default()
        };
        let shared = panel::Shared::new(opts.clone(), panel::Wiring::default());
        let panel = panel::build(opts, shared, 1).unwrap();
        panel.run().unwrap();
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
            s.windows().iter().any(|w| {
                w.app_id.as_deref() == Some(APP_ID) && (w.geometry.w, w.geometry.h) == (1280, 40)
            })
        })
        .unwrap();
    assert!(
        mapped,
        "the panel maps at 1280x40: {:?}",
        comp.state().windows()
    );
    let w = comp
        .state()
        .windows()
        .into_iter()
        .find(|w| w.app_id.as_deref() == Some(APP_ID))
        .unwrap();
    assert_eq!(
        w.title.as_deref(),
        Some("stormdesk panel"),
        "the panel's title"
    );

    quit.quit();
    let end = Instant::now() + LIMIT;
    while !client.is_finished() {
        assert!(Instant::now() < end, "the panel's event loop ends");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    client.join().unwrap();
    // The client's last requests may still be unread when its thread ends.
    let gone = comp
        .run_until(LIMIT, |s| {
            s.windows()
                .iter()
                .all(|w| w.app_id.as_deref() != Some(APP_ID))
        })
        .unwrap();
    assert!(gone, "the toplevel goes away");
}
