//! THEME-006 (#40): stormdesk's own cursor theme, `assets/icons/stormdesk/cursors`, loads where a
//! window names a cursor and the compositor offers no cursor-shape-v1: with `XCURSOR_PATH` on the
//! theme and `XCURSOR_SIZE=48`, the text cursor shows as its 48 px picture (the platform's own
//! arrow is 24 px). The theme is chosen through the environment, which a test sets only for a
//! process of its own: the test runs itself again with it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::state::PointerCursor;
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);
const APP_ID: &str = "own-cursors-test";
const CHILD: &str = "in_the_themes_environment";

slint::slint! {
    #[edition = "1.19"]
    export component CursorWindow inherits Window {
        title: "own cursors";
        no-frame: true;
        preferred-width: 200px;
        preferred-height: 100px;
        TouchArea { mouse-cursor: text; }
    }
}

#[test]
fn the_text_cursor_comes_from_our_theme() {
    let icons = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons");
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CHILD, "--ignored", "--nocapture"])
        .env("XCURSOR_PATH", icons)
        .env("XCURSOR_THEME", "stormdesk")
        .env("XCURSOR_SIZE", "48")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(text.contains("1 passed"), "the check ran: {text}");
}

#[test]
#[ignore = "run by the_text_cursor_comes_from_our_theme, in the theme's environment"]
fn in_the_themes_environment() {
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
    let mapped = |s: &stormdesk_compositor::state::State| {
        s.windows()
            .into_iter()
            .find(|w| w.app_id.as_deref() == Some(APP_ID) && w.surface_size.is_some())
    };
    assert!(comp.run_until(LIMIT, |s| mapped(s).is_some()).unwrap());
    let g = mapped(comp.state()).unwrap().geometry;
    comp.state_mut()
        .pointer_motion((f64::from(g.x) + 100.0, f64::from(g.y) + 50.0), 1);
    let shown = comp
        .run_until(LIMIT, |s| {
            s.pointer_cursor() == PointerCursor::Image(Some((48, 48)))
        })
        .unwrap();
    assert!(
        shown,
        "the theme's 48 px text cursor: {:?}",
        comp.state().pointer_cursor()
    );

    quit.quit();
    while !client.is_finished() {
        assert!(Instant::now() < end + LIMIT, "the client's thread ends");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    client.join().unwrap();
}
