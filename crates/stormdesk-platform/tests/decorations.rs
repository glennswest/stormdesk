//! COMP-003 (#8): a window on stormdesk-platform leaves its frame to the compositor, which draws
//! the title bar from the theme's tokens: the title, then minimize, maximize and close. Dragging
//! the title moves the window, a double-click on it maximizes and restores it, and the buttons
//! minimize, maximize or restore, and close it. A window with no frame gets none. It has a shadow
//! unless it is maximized, and follows the colour scheme (COMP-024). A process of
//! its own: Slint takes one platform per process.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use stormdesk_compositor::decoration::{BUTTON, TITLE_BAR};
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::policy::Rect;
use stormdesk_compositor::scene::SceneItem;
use stormdesk_compositor::state::codes::BTN_LEFT;
use stormdesk_compositor::state::{State, WindowInfo};
use stormdesk_proto::ipc::ShellToCompositor;
use stormdesk_theme::{DARK, LIGHT, Rgb, Shadow, Variant};
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);
const APP_ID: &str = "decorations-test";

slint::slint! {
    #[edition = "1.19"]
    export component Framed inherits Window {
        title: "decorations test";
        preferred-width: 300px;
        preferred-height: 200px;
    }
    export component Frameless inherits Window {
        title: "frameless";
        no-frame: true;
        preferred-width: 100px;
        preferred-height: 100px;
    }
}

fn window(s: &State, title: &str) -> Option<WindowInfo> {
    s.windows()
        .into_iter()
        .find(|w| w.title.as_deref() == Some(title))
}

/// The shadows on the output, after checking that each is directly below its title bar and that the
/// background is last (COMP-024-a).
fn shadows(s: &State) -> Vec<(Rect, Shadow)> {
    let scene = s.scene("headless-1");
    assert!(
        matches!(scene.last(), Some(SceneItem::Background { .. })),
        "{scene:?}"
    );
    let mut found = Vec::new();
    for (i, item) in scene.iter().enumerate() {
        if let SceneItem::Shadow {
            window,
            frame,
            shadow,
        } = item
        {
            assert!(
                matches!(&scene[i - 1], SceneItem::Title { window: w, .. } if w == window),
                "{scene:?}"
            );
            found.push((*frame, *shadow));
        }
    }
    found
}

fn argb(c: Rgb) -> u32 {
    0xff00_0000 | u32::from(c.0) << 16 | u32::from(c.1) << 8 | u32::from(c.2)
}

#[test]
fn the_compositor_draws_and_runs_the_title_bar() {
    let mut comp = Headless::new((1920, 1080)).unwrap();
    let stream = comp.connect().unwrap();
    let (quit_tx, quit_rx) = channel();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        quit_tx
            .send(stormdesk_platform::install(conn, APP_ID).unwrap())
            .unwrap();
        let frameless = Frameless::new().unwrap();
        frameless.show().unwrap();
        let w = Framed::new().unwrap();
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
    let mut t = 10;
    let mut click = |comp: &mut Headless, at: (f64, f64)| {
        let s = comp.state_mut();
        s.pointer_motion(at, t);
        s.pointer_button(BTN_LEFT, true, t + 1);
        s.pointer_button(BTN_LEFT, false, t + 2);
        t += 10;
        comp.dispatch(Duration::from_millis(10)).unwrap();
    };

    // Decorated: the frame is the 300×200 content with the title bar above it. The frameless
    // window is not.
    let decorated = |s: &State| {
        window(s, "decorations test").is_some_and(|w| {
            w.decorated
                && w.surface_size == Some((300, 200))
                && (w.geometry.w, w.geometry.h) == (300, 200 + TITLE_BAR)
        }) && window(s, "frameless").is_some_and(|w| !w.decorated)
    };
    assert!(
        comp.run_until(LIMIT, decorated).unwrap(),
        "{:?}",
        comp.state().windows()
    );
    let g = window(comp.state(), "decorations test").unwrap().geometry;
    let bar_y = f64::from(g.y) + 10.0;
    // Between the title and the buttons: the bar's own colour, from the tokens.
    let gap = (g.x + g.w - 3 * BUTTON - 6, g.y + 4);
    let shot = comp.state().screenshot();
    assert_eq!(
        shot.argb(gap.0, gap.1),
        Some(argb(LIGHT.surface[1])),
        "an inactive title bar is surface-1"
    );
    // The title is drawn: some pixel of its first letters is text-coloured, not the bar's.
    assert!(
        (g.x + 16..g.x + 60)
            .any(|x| (g.y + 8..g.y + 24).any(|y| shot.argb(x, y) != Some(argb(LIGHT.surface[1])))),
        "the title is drawn"
    );

    // Its shadow; the frameless window has none.
    assert_eq!(shadows(comp.state()), [(g, Variant::Light.shadow(2))]);
    // Its corner is round, so what is behind shows.
    assert_ne!(shot.argb(g.x, g.y), Some(argb(LIGHT.surface[1])));

    // A click on the title focuses it: an active bar is surface-2.
    click(&mut comp, (f64::from(g.x) + 40.0, bar_y));
    assert!(
        comp.run_until(LIMIT, |s| window(s, "decorations test")
            .is_some_and(|w| w.focused))
            .unwrap()
    );
    assert_eq!(
        comp.state().screenshot().argb(gap.0, gap.1),
        Some(argb(LIGHT.surface[2])),
        "an active title bar is surface-2"
    );
    assert_eq!(shadows(comp.state()), [(g, Variant::Light.shadow(3))]);

    // COMP-024-b: dark when the shell says so, and light again without a shell.
    let dark = ShellToCompositor::SetColorScheme { dark: true };
    assert!(comp.state_mut().shell_request(&dark));
    assert_eq!(
        comp.state().screenshot().argb(gap.0, gap.1),
        Some(argb(DARK.surface[2]))
    );
    assert_eq!(shadows(comp.state()), [(g, Variant::Dark.shadow(3))]);
    assert_eq!(
        comp.state().scene("headless-1").last(),
        Some(&SceneItem::Background { dark: true })
    );
    comp.state_mut().shell_ended();
    assert_eq!(
        comp.state().screenshot().argb(gap.0, gap.1),
        Some(argb(LIGHT.surface[2]))
    );

    // COMP-013: what comes and goes fades, until the shell says to reduce motion.
    assert!(comp.state().motion());
    let still = ShellToCompositor::SetReduceMotion { on: true };
    assert!(comp.state_mut().shell_request(&still));
    assert!(!comp.state().motion());
    comp.state_mut().shell_ended();
    assert!(comp.state().motion());

    // Dragging the title moves the window.
    let from = (f64::from(g.x) + 40.0, bar_y);
    let s = comp.state_mut();
    s.pointer_motion(from, 100);
    s.pointer_button(BTN_LEFT, true, 101);
    for step in 1..=10 {
        let k = f64::from(step) / 10.0;
        comp.state_mut()
            .pointer_motion((from.0 + 100.0 * k, from.1 + 50.0 * k), 101 + step);
    }
    comp.state_mut().pointer_button(BTN_LEFT, false, 120);
    let moved = Rect::new(g.x + 100, g.y + 50, g.w, g.h);
    assert!(
        comp.run_until(LIMIT, |s| window(s, "decorations test")
            .is_some_and(|w| w.geometry == moved))
            .unwrap()
    );

    // A double-click on the title maximizes: the frame fills the output, the content is the
    // rest below the bar.
    let title = (f64::from(moved.x) + 40.0, f64::from(moved.y) + 10.0);
    let s = comp.state_mut();
    s.pointer_motion(title, 200);
    for at in [201, 300] {
        s.pointer_button(BTN_LEFT, true, at);
        s.pointer_button(BTN_LEFT, false, at + 1);
    }
    let maximized = |s: &State| {
        window(s, "decorations test").is_some_and(|w| {
            w.maximized
                && w.geometry == Rect::new(0, 0, 1920, 1080)
                && w.surface_size == Some((1920, 1080 - TITLE_BAR))
        })
    };
    assert!(
        comp.run_until(LIMIT, maximized).unwrap(),
        "{:?}",
        comp.state().windows()
    );

    assert!(shadows(comp.state()).is_empty());

    // Its maximize button, now restore, puts it back.
    let restore = (1920.0 - f64::from(BUTTON) * 1.5, 10.0);
    click(&mut comp, restore);
    assert!(
        comp.run_until(LIMIT, |s| window(s, "decorations test")
            .is_some_and(|w| !w.maximized && w.geometry == moved))
            .unwrap()
    );

    // The close button lights up in the error colour under the pointer.
    let close = (
        f64::from(moved.x + moved.w) - f64::from(BUTTON) / 2.0,
        f64::from(moved.y) + 10.0,
    );
    comp.state_mut().pointer_motion(close, 400);
    comp.dispatch(Duration::from_millis(10)).unwrap();
    assert_eq!(
        comp.state()
            .screenshot()
            .argb(moved.x + moved.w - BUTTON / 2, moved.y + 6),
        Some(argb(LIGHT.error)),
        "a hovered close button"
    );

    // Minimize hides it; activating brings it back.
    let minimize = (
        f64::from(moved.x + moved.w) - f64::from(BUTTON) * 2.5,
        f64::from(moved.y) + 10.0,
    );
    click(&mut comp, minimize);
    assert!(
        comp.run_until(LIMIT, |s| window(s, "decorations test").is_none()
            && s.minimized()
                .iter()
                .any(|w| w.title.as_deref() == Some("decorations test")))
            .unwrap()
    );
    let id = comp.state().minimized()[0].id;
    assert!(comp.state_mut().activate(id));
    assert!(
        comp.run_until(LIMIT, |s| window(s, "decorations test")
            .is_some_and(|w| w.geometry == moved))
            .unwrap()
    );

    // Close closes it: the window goes.
    click(&mut comp, close);
    assert!(
        comp.run_until(LIMIT, |s| window(s, "decorations test").is_none())
            .unwrap(),
        "{:?}",
        comp.state().windows()
    );

    quit.quit();
    while !client.is_finished() {
        assert!(Instant::now() < end + 3 * LIMIT, "the client's thread ends");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    client.join().unwrap();
}
