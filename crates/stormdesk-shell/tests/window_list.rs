//! The window list on the panel, driven through the headless compositor with real pointer and
//! keyboard input (#21, #22, #23): the right-click menu (WLIST-005) as an overlay that takes the
//! keyboard and closes on a click outside (PANEL-008), a middle click starting a new instance
//! (WLIST-004), dragging a button (WLIST-008), and the keyboard on the panel (PANEL-009).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::state::codes::{
    BTN_LEFT, BTN_RIGHT, KEY_DOWN, KEY_ENTER, KEY_ESC, KEY_LEFTALT, KEY_LEFTMETA, KEY_P, KEY_RIGHT,
};
use stormdesk_model::apps::AppIndex;
use stormdesk_proto::PANEL_NAMESPACE;
use stormdesk_proto::ipc::{
    After, CompositorToShell, HotCornerAction, ShellToCompositor, ShellWindow, WindowId, read_frame,
};
use stormdesk_proto::menu::MenuFile;
use stormdesk_proto::window_list::WindowListFile;
use stormdesk_shell::ipc::Requests;
use stormdesk_shell::layer::{self, CompositorSender, MENU_NAMESPACE};
use stormdesk_shell::panel::{PanelOptions, Wiring};
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);
const BTN_MIDDLE: u32 = 0x112;
const KEY_A: u32 = 30;

/// The panel on a 1920×1080 output: 40 px at the bottom, so its buttons are at y 1044–1076.
/// The menu button takes 4–84; window-list button `i` starts at 88 + 164 i and is 160 wide.
const BUTTON_Y: f64 = 1060.0;
fn button_x(i: u32) -> f64 {
    f64::from(88 + 164 * i + 80)
}

struct Shell {
    comp: Headless,
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
    feed: CompositorSender,
    requests: mpsc::Receiver<ShellToCompositor>,
    time: u32,
}

impl Shell {
    fn start(dir: &Path, ends_machine: bool) -> Self {
        let mut comp = Headless::new((1920, 1080)).unwrap();
        let stream = comp.connect().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        // The compositor's end of the link is this test: it reads the panel's requests.
        let (shell_end, test_end) = UnixStream::pair().unwrap();
        let (req_tx, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = test_end;
            while let Ok(m) = read_frame::<_, ShellToCompositor>(&mut r) {
                if req_tx.send(m).is_err() {
                    return;
                }
            }
        });
        let mut apps = AppIndex::new();
        let launched = dir.join("launched");
        apps.insert(
            "org.example.A.desktop",
            &format!(
                "[Desktop Entry]\nType=Application\nName=App A\nExec=touch {}\n",
                launched.display()
            ),
            None,
        );
        let file = dir.join("window-list.toml");
        let menu_file = dir.join("menu.toml");
        let (feed, from_compositor) = layer::compositor_channel();
        let thread = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let conn = Connection::from_socket(stream).unwrap();
                let wiring = Wiring {
                    requests: Some(Requests::from_stream(shell_end)),
                    apps,
                    file: Some(file),
                    menu_file: Some(menu_file),
                    ends_machine,
                    ..Wiring::default()
                };
                layer::run_wired(
                    conn,
                    PanelOptions::default(),
                    wiring,
                    None,
                    Some(from_compositor),
                    Some(stop),
                )
                .unwrap();
            })
        };
        Self {
            comp,
            stop,
            thread,
            feed,
            requests,
            time: 0,
        }
    }

    fn until(&mut self, what: &str, mut ok: impl FnMut(&mut Self) -> bool) {
        let end = Instant::now() + LIMIT;
        while !ok(self) {
            assert!(Instant::now() < end, "never: {what}");
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    fn settle(&mut self) {
        self.comp
            .run_until(Duration::from_millis(300), |_| false)
            .unwrap();
    }

    fn tick(&mut self) -> u32 {
        self.time += 1;
        self.time
    }

    fn button(&mut self, p: (f64, f64), button: u32) {
        let t = self.tick();
        self.comp.state_mut().pointer_motion(p, t);
        let t = self.tick();
        self.comp.state_mut().pointer_button(button, true, t);
        let t = self.tick();
        self.comp.state_mut().pointer_button(button, false, t);
        self.settle();
    }

    fn key(&mut self, code: u32) {
        let t = self.tick();
        self.comp.state_mut().key(code, true, t);
        let t = self.tick();
        self.comp.state_mut().key(code, false, t);
        self.settle();
    }

    fn has_layer(&self, namespace: &str) -> bool {
        self.comp
            .state()
            .layers()
            .iter()
            .any(|l| l.namespace == namespace && l.buffer.is_some())
    }

    fn request(&mut self) -> ShellToCompositor {
        let end = Instant::now() + LIMIT;
        loop {
            if let Ok(r) = self.requests.try_recv() {
                return r;
            }
            assert!(Instant::now() < end, "no request from the panel");
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    fn no_request(&mut self) {
        self.settle();
        assert_eq!(self.requests.try_recv().ok(), None);
    }

    fn finish(self) {
        self.stop.store(true, Ordering::Relaxed);
        let mut comp = self.comp;
        while !self.thread.is_finished() {
            comp.dispatch(Duration::from_millis(10)).unwrap();
        }
        self.thread.join().unwrap();
    }
}

fn window(id: u64, app: &str, title: &str) -> ShellWindow {
    ShellWindow {
        id: WindowId(id),
        app_id: app.into(),
        title: title.into(),
        minimized: false,
        urgent: false,
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Two apps on the panel, A and B, one window each, none focused.
fn with_two_apps(dir: &Path) -> Shell {
    two_apps(Shell::start(dir, false))
}

fn two_apps(mut shell: Shell) -> Shell {
    shell
        .feed
        .send(CompositorToShell::Windows {
            windows: vec![
                window(1, "org.example.A", "A document"),
                window(2, "org.example.B", "B document"),
            ],
            focused: None,
        })
        .unwrap();
    shell.until("the panel", |s| s.has_layer(PANEL_NAMESPACE));
    shell.settle();
    shell
}

/// WLIST-005, PANEL-008: a right click opens the app's menu over the output; it has the
/// keyboard, the arrows and Enter choose a window, and a click outside closes it.
#[test]
fn wlist_005_menu_by_pointer_and_keys() {
    let dir = scratch("wl-menu");
    let mut shell = with_two_apps(&dir);

    shell.button((button_x(0), BUTTON_Y), BTN_RIGHT);
    shell.until("the menu", |s| s.has_layer(MENU_NAMESPACE));
    let menu = shell
        .comp
        .state()
        .layers()
        .into_iter()
        .find(|l| l.namespace == MENU_NAMESPACE)
        .unwrap();
    assert_eq!(format!("{:?}", menu.layer), "Overlay");
    assert_eq!((menu.geometry.w, menu.geometry.h), (1920, 1080));
    shell.until("the menu has the keyboard", |s| {
        s.comp.state().keyboard_layer().as_deref() == Some(MENU_NAMESPACE)
    });
    // The first entry is A's window.
    shell.key(KEY_DOWN);
    shell.key(KEY_ENTER);
    assert_eq!(
        shell.request(),
        ShellToCompositor::ActivateWindow {
            window: WindowId(1)
        }
    );
    shell.until("the menu closes", |s| !s.has_layer(MENU_NAMESPACE));

    // Opened again and dismissed with a click far from it: nothing is asked of the compositor.
    shell.button((button_x(1), BUTTON_Y), BTN_RIGHT);
    shell.until("the menu again", |s| s.has_layer(MENU_NAMESPACE));
    shell.button((1500.0, 200.0), BTN_LEFT);
    shell.until("the menu closes on a click outside", |s| {
        !s.has_layer(MENU_NAMESPACE)
    });
    shell.no_request();

    // Esc closes it too.
    shell.button((button_x(1), BUTTON_Y), BTN_RIGHT);
    shell.until("the menu a third time", |s| {
        s.has_layer(MENU_NAMESPACE)
            && s.comp.state().keyboard_layer().as_deref() == Some(MENU_NAMESPACE)
    });
    shell.key(KEY_ESC);
    shell.until("Esc closes the menu", |s| !s.has_layer(MENU_NAMESPACE));
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// WLIST-003 and WLIST-004: a click activates the app's window; a middle click starts a new
/// instance from its desktop entry.
#[test]
fn wlist_003_004_click_and_middle_click() {
    let dir = scratch("wl-click");
    let mut shell = with_two_apps(&dir);
    shell.button((button_x(1), BUTTON_Y), BTN_LEFT);
    assert_eq!(
        shell.request(),
        ShellToCompositor::ActivateWindow {
            window: WindowId(2)
        }
    );
    shell.button((button_x(0), BUTTON_Y), BTN_MIDDLE);
    // It asks for an activation token first, and starts the app without one when none comes.
    assert_eq!(shell.request(), ShellToCompositor::RequestLaunchToken);
    let launched = dir.join("launched");
    shell.until("the app starts", |_| launched.exists());
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// WLIST-008: dragging A's button one place right puts B first, and the order is kept.
#[test]
fn wlist_008_drag_reorders_and_keeps() {
    let dir = scratch("wl-drag");
    let mut shell = with_two_apps(&dir);
    let t = shell.tick();
    shell
        .comp
        .state_mut()
        .pointer_motion((button_x(0), BUTTON_Y), t);
    let t = shell.tick();
    shell.comp.state_mut().pointer_button(BTN_LEFT, true, t);
    for step in 1..=12 {
        let t = shell.tick();
        let x = button_x(0) + 164.0 * f64::from(step) / 12.0;
        shell.comp.state_mut().pointer_motion((x, BUTTON_Y), t);
        shell.comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    let t = shell.tick();
    shell.comp.state_mut().pointer_button(BTN_LEFT, false, t);
    let file = dir.join("window-list.toml");
    shell.until("the order is saved", |_| {
        std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| WindowListFile::parse(&t).ok())
            .is_some_and(|f| f.order == ["org.example.B", "org.example.A"])
    });
    // A drag is not a click.
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// PANEL-009: Super+Alt+P gives the panel the keyboard; the arrows move along its items, Enter
/// activates one, Esc gives the keyboard back.
#[test]
fn panel_009_keyboard_navigation() {
    let dir = scratch("wl-keys");
    let mut shell = with_two_apps(&dir);
    let t = shell.tick();
    shell.comp.state_mut().pointer_motion((960.0, 500.0), t);
    for (code, pressed) in [
        (KEY_LEFTMETA, true),
        (KEY_LEFTALT, true),
        (KEY_P, true),
        (KEY_P, false),
        (KEY_LEFTALT, false),
        (KEY_LEFTMETA, false),
    ] {
        let t = shell.tick();
        shell.comp.state_mut().key(code, pressed, t);
    }
    shell.until("the panel has the keyboard", |s| {
        s.comp.state().keyboard_layer().as_deref() == Some(PANEL_NAMESPACE)
    });
    shell.settle();
    // From the menu button: right to A, right to B, Enter.
    shell.key(KEY_RIGHT);
    shell.key(KEY_RIGHT);
    shell.key(KEY_ENTER);
    assert_eq!(
        shell.request(),
        ShellToCompositor::ActivateWindow {
            window: WindowId(2)
        }
    );
    shell.key(KEY_ESC);
    shell.until("the panel gives the keyboard back", |s| {
        s.comp.state().keyboard_layer().is_none()
    });
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// SESS-004-c: the windows that block logging out are listed over the desktop, and Esc stays.
#[test]
fn sess_004_c_esc_stays_logged_in() {
    let dir = scratch("wl-logout");
    let mut shell = with_two_apps(&dir);
    shell
        .feed
        .send(CompositorToShell::LogOutBlocked {
            windows: vec![WindowId(2)],
        })
        .unwrap();
    shell.until("the list", |s| {
        s.has_layer(MENU_NAMESPACE)
            && s.comp.state().keyboard_layer().as_deref() == Some(MENU_NAMESPACE)
    });
    shell.key(KEY_ESC);
    assert_eq!(shell.request(), ShellToCompositor::CancelLogOut);
    shell.until("the list closes", |s| !s.has_layer(MENU_NAMESPACE));
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The menu button, and the first app in the menu it opens: the menu is 640 × 480 above the panel,
/// its third column holds the apps.
const MENU_BUTTON: (f64, f64) = (44.0, BUTTON_Y);
const FIRST_APP: (f64, f64) = (400.0, 630.0);

fn saved_menu(dir: &Path) -> MenuFile {
    std::fs::read_to_string(dir.join("menu.toml"))
        .ok()
        .and_then(|t| MenuFile::parse(&t).ok())
        .unwrap_or_default()
}

/// SESS-005-a: the last row at the menu's left asks whether to shut down. Esc closes it all with
/// nothing asked of the compositor; Enter asks it to end the session and then the machine.
#[test]
fn sess_005_a_shut_down_asks_once_more() {
    let dir = scratch("menu-shut-down");
    let mut shell = two_apps(Shell::start(&dir, true));
    let last_row = (80.0, 1016.0);
    for code in [KEY_ESC, KEY_ENTER] {
        shell.button(MENU_BUTTON, BTN_LEFT);
        shell.until("the menu", |s| {
            s.has_layer(MENU_NAMESPACE)
                && s.comp.state().keyboard_layer().as_deref() == Some(MENU_NAMESPACE)
        });
        shell.settle();
        shell.button(last_row, BTN_LEFT);
        assert!(shell.has_layer(MENU_NAMESPACE), "it asks first");
        shell.no_request();
        shell.key(code);
        shell.until("the menu closes", |s| !s.has_layer(MENU_NAMESPACE));
    }
    assert_eq!(
        shell.request(),
        ShellToCompositor::LogOut {
            force: false,
            after: After::ShutDown,
        }
    );
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// MENU-001-a, MENU-007: type to search, Enter starts the first result, Esc closes.
#[test]
fn menu_001_a_type_and_enter_starts_an_app() {
    let dir = scratch("menu-search");
    let mut shell = with_two_apps(&dir);
    let open = |shell: &mut Shell| {
        shell.button(MENU_BUTTON, BTN_LEFT);
        shell.until("the menu", |s| {
            s.has_layer(MENU_NAMESPACE)
                && s.comp.state().keyboard_layer().as_deref() == Some(MENU_NAMESPACE)
        });
        shell.settle();
    };
    open(&mut shell);
    for code in [KEY_A, KEY_P, KEY_P] {
        shell.key(code);
    }
    shell.key(KEY_ENTER);
    assert_eq!(shell.request(), ShellToCompositor::RequestLaunchToken);
    shell.until("the menu closes", |s| !s.has_layer(MENU_NAMESPACE));
    let launched = dir.join("launched");
    shell.until("the app starts", |_| launched.exists());
    let id = "org.example.A.desktop";
    assert_eq!(saved_menu(&dir).launches.get(id), Some(&1));

    // A search with no result starts nothing.
    open(&mut shell);
    shell.key(KEY_P);
    shell.key(KEY_P);
    shell.key(KEY_P);
    shell.key(KEY_ENTER);
    shell.no_request();
    shell.key(KEY_ESC);
    shell.until("the menu closes", |s| !s.has_layer(MENU_NAMESPACE));
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// MENU-002-a: a right click on an app offers to make it a favourite, which is kept.
#[test]
fn menu_002_a_favourites_are_kept() {
    let dir = scratch("menu-favourites");
    let mut shell = with_two_apps(&dir);
    let id = "org.example.A.desktop".to_owned();
    for favourite in [true, false] {
        shell.button(MENU_BUTTON, BTN_LEFT);
        shell.until("the menu", |s| s.has_layer(MENU_NAMESPACE));
        shell.settle();
        shell.button(FIRST_APP, BTN_RIGHT);
        shell.until("the app's menu", |s| s.has_layer(MENU_NAMESPACE));
        shell.settle();
        shell.key(KEY_DOWN);
        shell.key(KEY_ENTER);
        shell.until("the favourites are saved", |_| {
            saved_menu(&dir).favourites.contains(&id) == favourite && dir.join("menu.toml").exists()
        });
        shell.until("the menu closes", |s| !s.has_layer(MENU_NAMESPACE));
    }
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// MENU-001-b: what the compositor sends for Super opens the menu, and closes it.
#[test]
fn menu_001_b_super_opens_and_closes_the_menu() {
    let dir = scratch("menu-super");
    let mut shell = with_two_apps(&dir);
    for open in [true, false, true] {
        let action = HotCornerAction::OpenMenu;
        shell
            .feed
            .send(CompositorToShell::HotCorner { action })
            .unwrap();
        shell.until("the menu opens or closes", |s| {
            s.has_layer(MENU_NAMESPACE) == open
        });
    }
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// PANEL-008-a, PANEL-003: a click on the clock opens the calendar, whose arrows turn the month; Esc closes
/// it, as does a click outside it.
#[test]
fn panel_008_a_the_calendar_opens_and_closes() {
    let dir = scratch("calendar");
    let mut shell = with_two_apps(&dir);
    // The clock is as wide as the menu button, at the other end.
    let clock = (1920.0 - 44.0, BUTTON_Y);
    let picture = |s: &Shell| {
        let layers = s.comp.state().layers();
        let l = layers.iter().find(|l| l.namespace == MENU_NAMESPACE)?;
        let b = l.buffer.as_ref()?;
        // Where the month's days are, above the clock.
        let days = (740..960).flat_map(|y| (1650..1900).map(move |x| (x, y)));
        Some(days.map(|(x, y)| b.argb(x, y)).collect::<Vec<_>>())
    };
    shell.button(clock, BTN_LEFT);
    shell.until("the calendar", |s| picture(s).is_some());
    shell.settle();
    let first = picture(&shell);
    shell.key(KEY_RIGHT);
    shell.until("the next month", |s| picture(s) != first);
    shell.key(KEY_ESC);
    shell.until("the calendar closes", |s| !s.has_layer(MENU_NAMESPACE));
    shell.button(clock, BTN_LEFT);
    shell.until("the calendar again", |s| s.has_layer(MENU_NAMESPACE));
    shell.settle();
    shell.button((400.0, 300.0), BTN_LEFT);
    shell.until("a click outside", |s| !s.has_layer(MENU_NAMESPACE));
    shell.no_request();
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// COMP-010-b: a click on a menu that opened under a pointer at rest is the menu's, each time.
#[test]
fn comp_010_b_a_click_without_a_movement_reaches_the_menu() {
    let dir = scratch("menu-still-pointer");
    let mut shell = with_two_apps(&dir);
    let t = shell.tick();
    shell.comp.state_mut().pointer_motion(FIRST_APP, t);
    shell.settle();
    for started in 1..=2 {
        let action = HotCornerAction::OpenMenu;
        shell
            .feed
            .send(CompositorToShell::HotCorner { action })
            .unwrap();
        shell.until("the menu", |s| s.has_layer(MENU_NAMESPACE));
        shell.settle();
        for pressed in [true, false] {
            let t = shell.tick();
            shell.comp.state_mut().pointer_button(BTN_LEFT, pressed, t);
        }
        shell.until("the menu closes", |s| !s.has_layer(MENU_NAMESPACE));
        assert_eq!(shell.request(), ShellToCompositor::RequestLaunchToken);
        let id = "org.example.A.desktop";
        assert_eq!(saved_menu(&dir).launches.get(id), Some(&started));
    }
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// WLIST-011: with more apps than fit at their full width, the last one's button is still on the
/// panel, before the clock.
#[test]
fn wlist_011_many_apps_all_fit() {
    let dir = scratch("wl-many");
    let mut shell = with_two_apps(&dir);
    let windows = (1..=20)
        .map(|i| window(i, &format!("app{i}"), &format!("Window {i}")))
        .collect();
    shell
        .feed
        .send(CompositorToShell::Windows {
            windows,
            focused: None,
        })
        .unwrap();
    // 1920 less the menu, the clock and three gaps, by 20, less a gap.
    let pitch = f64::from(1920 - 160 - 12) / 20.0;
    let last = 88.0 + pitch * 19.5;
    let end = Instant::now() + LIMIT;
    loop {
        shell.settle();
        shell.button((last, BUTTON_Y), BTN_LEFT);
        let want = ShellToCompositor::ActivateWindow {
            window: WindowId(20),
        };
        // The first clicks may come before the shell has the windows.
        if shell.requests.try_iter().any(|r| r == want) {
            break;
        }
        assert!(Instant::now() < end, "the last button is under the click");
    }
    shell.finish();
    std::fs::remove_dir_all(&dir).unwrap();
}
