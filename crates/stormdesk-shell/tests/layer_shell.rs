//! PANEL-001 (spike #3): the shell's panel, drawn by Slint, as a wlr-layer-shell surface — checked
//! against the headless compositor (COMP-001).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::policy::Rect;
use stormdesk_compositor::state::LayerInfo;
use stormdesk_shell::layer::{self, NAMESPACE};
use stormdesk_shell::panel::PanelOptions;
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);

fn panel_layer(comp: &Headless) -> Option<LayerInfo> {
    comp.state()
        .layers()
        .into_iter()
        .find(|l| l.namespace == NAMESPACE && l.buffer.is_some())
}

/// Run the panel against a headless compositor and hand `check` what the compositor saw while the
/// panel was up: its layer surface and the output's usable area.
fn run_panel(dark: bool, check: impl FnOnce(LayerInfo, Rect)) {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let stream = comp.connect().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let client = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let conn = Connection::from_socket(stream).unwrap();
            layer::run(conn, PanelOptions { demo: true, dark }, Some(stop)).unwrap();
        })
    };
    let mapped = comp.run_until(LIMIT, |s| {
        s.layers()
            .iter()
            .any(|l| l.namespace == NAMESPACE && l.buffer.is_some())
    });
    let layer = panel_layer(&comp);
    let usable = comp.state().usable_area();
    stop.store(true, Ordering::Relaxed);
    // Keep serving the client until it has seen the stop and returned.
    let _ = comp.run_until(Duration::from_millis(500), |_| client.is_finished());
    client.join().unwrap();
    assert!(mapped.unwrap(), "the panel never committed a frame");
    check(layer.unwrap(), usable);
}

/// PANEL-001: one panel, bottom edge, 40 logical px, exclusive zone.
#[test]
fn panel_001_bottom_edge_40px_exclusive_zone() {
    run_panel(false, |l, usable| {
        assert_eq!(l.geometry, Rect::new(0, 1040, 1920, 40));
        assert_eq!(l.exclusive_zone, 40);
        assert!(l.anchor.bottom && l.anchor.left && l.anchor.right && !l.anchor.top);
        assert_eq!(usable, Rect::new(0, 0, 1920, 1040));
        let frame = l.buffer.unwrap();
        assert_eq!((frame.width, frame.height), (1920, 40));
        // The spacer between the window list and the clock shows the panel background,
        // surface-1 from the theme: opaque white in the light theme. So Slint drew this frame.
        assert_eq!(frame.argb(960, 20), Some(0xffff_ffff));
    });
}

#[test]
fn panel_dark_theme_frame() {
    run_panel(true, |l, _| {
        // Dark surface-1 from stormdesk-theme.
        assert_eq!(l.buffer.unwrap().argb(960, 20), Some(0xff25_262a));
    });
}
