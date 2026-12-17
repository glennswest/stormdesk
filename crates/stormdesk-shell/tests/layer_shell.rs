//! PANEL-001 (spike #3): the shell's panel, drawn by Slint, as a wlr-layer-shell surface — checked
//! against the headless compositor (COMP-001).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::policy::Rect;
use stormdesk_compositor::state::LayerInfo;
use stormdesk_shell::layer::{self, NAMESPACE, SettingsSender};
use stormdesk_shell::panel::PanelOptions;
use stormdesk_shell::settings::{Edge, ShellSettings};
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);

/// A panel running against a headless compositor, with a channel for settings changes.
struct Running {
    comp: Headless,
    stop: Arc<AtomicBool>,
    client: std::thread::JoinHandle<()>,
    settings: SettingsSender,
}

impl Running {
    fn start(settings: ShellSettings) -> Self {
        let mut comp = Headless::new((1920, 1080)).unwrap();
        let stream = comp.connect().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = layer::settings_channel();
        let client = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let conn = Connection::from_socket(stream).unwrap();
                let opts = PanelOptions {
                    demo: true,
                    settings,
                };
                layer::run(conn, opts, Some(rx), Some(stop)).unwrap();
            })
        };
        Self {
            comp,
            stop,
            client,
            settings: tx,
        }
    }

    /// Serve the panel until its layer surface, with a frame, satisfies `ok`; then return what
    /// the compositor sees: the surface and the output's usable area.
    fn wait_for(&mut self, mut ok: impl FnMut(&LayerInfo) -> bool) -> (LayerInfo, Rect) {
        let seen = self
            .comp
            .run_until(LIMIT, |s| {
                s.layers()
                    .iter()
                    .any(|l| l.namespace == NAMESPACE && l.buffer.is_some() && ok(l))
            })
            .unwrap();
        assert!(seen, "the panel never committed the expected frame");
        let layer = self
            .comp
            .state()
            .layers()
            .into_iter()
            .find(|l| l.namespace == NAMESPACE && l.buffer.is_some() && ok(l))
            .unwrap();
        (layer, self.comp.state().usable_area())
    }

    /// The outputs that have a panel with a frame, by name, sorted.
    fn panels(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .comp
            .state()
            .layers()
            .into_iter()
            .filter(|l| l.namespace == NAMESPACE && l.buffer.is_some())
            .map(|l| l.output)
            .collect();
        names.sort();
        names
    }

    fn wait_for_panels(&mut self, want: &[&str]) {
        let end = std::time::Instant::now() + LIMIT;
        while self.panels() != want {
            assert!(
                std::time::Instant::now() < end,
                "panels on {:?}, wanted {want:?}",
                self.panels()
            );
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Keep serving the client until it has seen the stop and returned.
        let client = self.client;
        let _ = self
            .comp
            .run_until(Duration::from_millis(500), |_| client.is_finished());
        client.join().unwrap();
    }
}

/// Run the panel against a headless compositor and hand `check` what the compositor saw while the
/// panel was up: its layer surface and the output's usable area.
fn run_panel(dark: bool, check: impl FnOnce(LayerInfo, Rect)) {
    let mut run = Running::start(ShellSettings {
        dark,
        ..ShellSettings::default()
    });
    let (layer, usable) = run.wait_for(|_| true);
    run.stop();
    check(layer, usable);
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

/// #56: panel.edge and panel.height from the settings place the surface.
#[test]
fn settings_place_the_panel_on_the_top_edge() {
    let mut run = Running::start(ShellSettings {
        edge: Edge::Top,
        panel_height: 32,
        ..ShellSettings::default()
    });
    let (l, usable) = run.wait_for(|_| true);
    run.stop();
    assert_eq!(l.geometry, Rect::new(0, 0, 1920, 32));
    assert!(l.anchor.top && l.anchor.left && l.anchor.right && !l.anchor.bottom);
    assert_eq!(l.exclusive_zone, 32);
    assert_eq!(usable, Rect::new(0, 32, 1920, 1048));
    let frame = l.buffer.unwrap();
    assert_eq!((frame.width, frame.height), (1920, 32));
}

/// #56, SET-003: a change while the panel runs applies at once: edge, height and theme.
#[test]
fn settings_apply_live() {
    let mut run = Running::start(ShellSettings::default());
    let (l, _) = run.wait_for(|_| true);
    assert_eq!(l.geometry, Rect::new(0, 1040, 1920, 40));
    run.settings
        .send(ShellSettings {
            edge: Edge::Top,
            panel_height: 48,
            dark: true,
            all_workspaces: false,
        })
        .unwrap();
    let (l, usable) = run.wait_for(|l| {
        l.geometry == Rect::new(0, 0, 1920, 48)
            && l.buffer
                .as_ref()
                .is_some_and(|b| b.height == 48 && b.argb(960, 24) == Some(0xff25_262a))
    });
    run.stop();
    assert_eq!(l.exclusive_zone, 48);
    assert_eq!(usable, Rect::new(0, 48, 1920, 1032));
}

/// Checks a left or right panel's frame: 40 px wide and full height, with the buttons stacked at
/// the top (something drawn below the menu button) and the background spacer below them.
fn assert_vertical_frame(l: &LayerInfo) {
    let frame = l.buffer.as_ref().unwrap();
    assert_eq!((frame.width, frame.height), (40, 1080));
    assert!(
        (48..300).any(|y| frame.argb(20, y) != Some(0xffff_ffff)),
        "no window-list buttons below the menu button"
    );
    assert_eq!(frame.argb(20, 700), Some(0xffff_ffff), "spacer");
}

/// PANEL-006 (#63): a left panel runs the full height, 40 px wide, and reserves its width.
#[test]
fn panel_006_left_edge() {
    let mut run = Running::start(ShellSettings {
        edge: Edge::Left,
        ..ShellSettings::default()
    });
    let (l, usable) = run.wait_for(|_| true);
    run.stop();
    assert_eq!(l.geometry, Rect::new(0, 0, 40, 1080));
    assert!(l.anchor.left && l.anchor.top && l.anchor.bottom && !l.anchor.right);
    assert_eq!(l.exclusive_zone, 40);
    assert_eq!(usable, Rect::new(40, 0, 1880, 1080));
    assert_vertical_frame(&l);
}

/// PANEL-006 (#63): a change to the right edge applies live.
#[test]
fn panel_006_right_edge_live() {
    let mut run = Running::start(ShellSettings::default());
    run.wait_for(|_| true);
    run.settings
        .send(ShellSettings {
            edge: Edge::Right,
            ..ShellSettings::default()
        })
        .unwrap();
    let (l, usable) = run.wait_for(|l| {
        l.geometry == Rect::new(1880, 0, 40, 1080)
            && l.buffer.as_ref().is_some_and(|b| b.height == 1080)
    });
    run.stop();
    assert!(l.anchor.right && l.anchor.top && l.anchor.bottom && !l.anchor.left);
    assert_eq!(l.exclusive_zone, 40);
    assert_eq!(usable, Rect::new(0, 0, 1880, 1080));
    assert_vertical_frame(&l);
}

/// #7: each panel follows its output's scale (fractional ones included) and size: it draws
/// scale × logical pixels at its logical size.
#[test]
fn panels_follow_their_outputs_scale_and_size() {
    use stormdesk_compositor::arrangement::{ArrangementFile, Monitor};

    let mut run = Running::start(ShellSettings::default());
    run.wait_for(|_| true);

    // 1920×1080 at 1.5 is 1280×720 logical: the panel is 1280×40, drawn as 1920×60.
    run.comp.state_mut().set_output_scale(1.5);
    let (l, usable) = run.wait_for(|l| {
        l.buffer
            .as_ref()
            .is_some_and(|b| (b.width, b.height) == (1920, 60))
    });
    assert_eq!(l.geometry, Rect::new(0, 680, 1280, 40));
    assert_eq!(usable, Rect::new(0, 0, 1280, 680));

    // A 4K monitor at scale 2 becomes primary and gets its own panel, 1920×40 drawn as 3840×80.
    let user = ArrangementFile::parse(
        r#"
        [[arrangement]]
        [[arrangement.monitor]]
        connector = "headless-1"
        x = 0
        y = 0
        [[arrangement.monitor]]
        connector = "DP-1"
        x = 1920
        y = 0
        scale = 2.0
        primary = true
        "#,
    )
    .unwrap();
    let state = run.comp.state_mut();
    state.set_arrangements(user.arrangement, Vec::new());
    state.add_output(Monitor {
        connector: "DP-1".into(),
        make: "Maker".into(),
        model: "Wide".into(),
        serial: "1".into(),
        modes: vec![(3840, 2160).into()],
        scale: 1.0,
    });
    let (l, usable) = run.wait_for(|l| {
        l.output == "DP-1"
            && l.buffer
                .as_ref()
                .is_some_and(|b| (b.width, b.height) == (3840, 80))
    });
    assert_eq!(l.geometry, Rect::new(1920, 1040, 1920, 40));
    assert_eq!(usable, Rect::new(1920, 0, 1920, 1040));
    assert_eq!(
        run.comp.state().usable_area_of("headless-1"),
        Some(Rect::new(0, 0, 1920, 1040))
    );
    run.stop();
}

/// PANEL-010-a (#67): with two outputs there is a panel on each, sized to its output; a third
/// output plugged in gets one; unplugging an output removes its panel, and the others stay.
#[test]
fn panel_010_a_a_panel_on_every_output() {
    use stormdesk_compositor::arrangement::Monitor;

    let monitor = |connector: &str, mode: (i32, i32), scale: f64| Monitor {
        connector: connector.into(),
        make: "Maker".into(),
        model: "Model".into(),
        serial: connector.into(),
        modes: vec![mode.into()],
        scale,
    };
    let mut run = Running::start(ShellSettings::default());
    run.comp
        .state_mut()
        .add_output(monitor("DP-1", (2560, 1440), 1.0));
    run.wait_for_panels(&["DP-1", "headless-1"]);
    let (l, _) = run.wait_for(|l| l.output == "DP-1");
    assert_eq!(l.geometry, Rect::new(1920, 1400, 2560, 40));
    assert_eq!(
        run.comp.state().usable_area_of("DP-1"),
        Some(Rect::new(1920, 0, 2560, 1400))
    );

    run.comp
        .state_mut()
        .add_output(monitor("DP-2", (3840, 2160), 2.0));
    run.wait_for_panels(&["DP-1", "DP-2", "headless-1"]);
    let (l, _) = run.wait_for(|l| {
        l.output == "DP-2" && l.buffer.as_ref().is_some_and(|b| b.width == 3840)
    });
    assert_eq!(l.geometry, Rect::new(4480, 1040, 1920, 40));

    assert!(run.comp.state_mut().remove_output("DP-1"));
    run.wait_for_panels(&["DP-2", "headless-1"]);
    assert_eq!(run.comp.state().outputs().len(), 2);
    // DP-2 moved left into the place DP-1 left; its panel came with it.
    let (l, _) = run.wait_for(|l| l.output == "DP-2");
    assert_eq!(l.geometry, Rect::new(1920, 1040, 1920, 40));
    run.stop();
}
