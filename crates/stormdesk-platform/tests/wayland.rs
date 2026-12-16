//! stormdesk-platform against the headless compositor: a Slint window opens as a toplevel at its
//! preferred size, takes clicks and typing (with Shift and key repeat), and goes away when the
//! event loop ends.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::state::WindowInfo;
use stormdesk_platform::QuitHandle;
use wayland_client::Connection;

const LIMIT: Duration = Duration::from_secs(20);
const APP_ID: &str = "platform-test";

// Linux input event codes.
const BTN_LEFT: u32 = 0x110;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_H: u32 = 35;
const KEY_I: u32 = 23;
const KEY_A: u32 = 30;

slint::slint! {
    #[edition = "1.19"]
    export component TestWindow inherits Window {
        title: "platform test";
        preferred-width: 300px;
        preferred-height: 200px;
        in-out property <int> clicks;
        callback clicked(int);
        callback edited(string);
        TouchArea {
            x: 0; y: 0; width: 300px; height: 100px;
            clicked => {
                root.clicks += 1;
                root.clicked(root.clicks);
            }
        }
        TextInput {
            x: 0; y: 100px; width: 300px; height: 100px;
            edited => { root.edited(self.text); }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Event {
    Clicked(i32),
    Edited(String),
    Done,
}

/// A Slint window on its own thread, on the platform, connected to a headless compositor.
struct Client {
    comp: Headless,
    events: Receiver<Event>,
    quit: QuitHandle,
    thread: std::thread::JoinHandle<()>,
    time: u32,
}

impl Client {
    fn start() -> Self {
        let mut comp = Headless::new((1280, 800)).unwrap();
        let stream = comp.connect().unwrap();
        let (tx, events) = channel();
        let (quit_tx, quit_rx) = channel();
        let thread = std::thread::spawn(move || run_window(stream, tx, quit_tx));
        // The client installs its platform in its first roundtrip, which the compositor serves.
        let end = Instant::now() + LIMIT;
        let quit = loop {
            if let Ok(q) = quit_rx.try_recv() {
                break q;
            }
            assert!(
                Instant::now() < end && !thread.is_finished(),
                "the client installs its platform"
            );
            comp.dispatch(Duration::from_millis(10)).unwrap();
        };
        Self {
            comp,
            events,
            quit,
            thread,
            time: 0,
        }
    }

    fn window(&self) -> Option<WindowInfo> {
        self.comp
            .state()
            .windows()
            .into_iter()
            .find(|w| w.app_id.as_deref() == Some(APP_ID))
    }

    /// Serve the client until the window is mapped at its preferred size.
    fn mapped(&mut self) -> WindowInfo {
        let ok = self
            .comp
            .run_until(LIMIT, |s| {
                s.windows().iter().any(|w| {
                    w.app_id.as_deref() == Some(APP_ID)
                        && (w.geometry.w, w.geometry.h) == (300, 200)
                })
            })
            .unwrap();
        assert!(
            ok,
            "the window maps at 300x200: {:?}",
            self.comp.state().windows()
        );
        self.window().unwrap()
    }

    /// Serve the client until it reports an event satisfying `want`.
    fn wait_for(&mut self, mut want: impl FnMut(&Event) -> bool) -> Event {
        let end = Instant::now() + LIMIT;
        loop {
            while let Ok(e) = self.events.try_recv() {
                if want(&e) {
                    return e;
                }
            }
            assert!(Instant::now() < end, "no matching event from the client");
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    fn tick(&mut self) -> u32 {
        self.time += 10;
        self.time
    }

    fn click(&mut self, at: (f64, f64)) {
        let t = self.tick();
        self.comp.state_mut().pointer_motion(at, t);
        let t = self.tick();
        self.comp.state_mut().pointer_button(BTN_LEFT, true, t);
        let t = self.tick();
        self.comp.state_mut().pointer_button(BTN_LEFT, false, t);
        self.comp.dispatch(Duration::from_millis(10)).unwrap();
    }

    fn key(&mut self, code: u32, pressed: bool) {
        let t = self.tick();
        self.comp.state_mut().key(code, pressed, t);
        self.comp.dispatch(Duration::from_millis(10)).unwrap();
    }

    /// End the client's event loop and serve it until its thread is done.
    fn finish(mut self) -> Headless {
        self.quit.quit();
        self.wait_for(|e| *e == Event::Done);
        self.thread.join().unwrap();
        self.comp
    }
}

fn run_window(stream: std::os::unix::net::UnixStream, tx: Sender<Event>, quit: Sender<QuitHandle>) {
    let conn = Connection::from_socket(stream).unwrap();
    quit.send(stormdesk_platform::install(conn, APP_ID).unwrap())
        .unwrap();
    let w = TestWindow::new().unwrap();
    let clicked = tx.clone();
    w.on_clicked(move |n| {
        let _ = clicked.send(Event::Clicked(n));
    });
    let edited = tx.clone();
    w.on_edited(move |s| {
        let _ = edited.send(Event::Edited(s.to_string()));
    });
    w.run().unwrap();
    let _ = tx.send(Event::Done);
}

// Slint takes one platform per process, so one test drives one window through every step.
#[test]
fn a_window_on_the_platform() {
    let mut client = Client::start();
    let w = client.mapped();
    assert_eq!(
        w.title.as_deref(),
        Some("platform test"),
        "the window's title"
    );
    let g = w.geometry;

    // Clicks reach Slint.
    let top = (f64::from(g.x) + 150.0, f64::from(g.y) + 50.0);
    client.click(top);
    assert_eq!(
        client.wait_for(|e| matches!(e, Event::Clicked(_))),
        Event::Clicked(1)
    );
    client.click(top);
    assert_eq!(
        client.wait_for(|e| matches!(e, Event::Clicked(_))),
        Event::Clicked(2),
        "a second click counts again"
    );

    // Typing reaches a focused text input: a click focuses the window (compositor) and the
    // text input (Slint).
    client.click((f64::from(g.x) + 150.0, f64::from(g.y) + 150.0));
    client.key(KEY_LEFTSHIFT, true);
    client.key(KEY_H, true);
    client.key(KEY_H, false);
    client.key(KEY_LEFTSHIFT, false);
    client.key(KEY_I, true);
    client.key(KEY_I, false);
    assert_eq!(
        client.wait_for(|e| *e == Event::Edited("Hi".into())),
        Event::Edited("Hi".into()),
        "Shift+H then I types \"Hi\""
    );

    // A held key repeats: the compositor's repeat is 600 ms, then 25 a second.
    client.key(KEY_A, true);
    let held = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < held {
        client.comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    client.key(KEY_A, false);
    let e = client.wait_for(|e| matches!(e, Event::Edited(s) if s.len() >= 5));
    let Event::Edited(text) = e else {
        unreachable!("wait_for returned a matching event")
    };
    assert!(
        text.starts_with("Hi") && text[2..].chars().all(|c| c == 'a'),
        "only the held key repeats: {text:?}"
    );

    // The toplevel goes away when the event loop ends.
    let comp = client.finish();
    assert!(
        comp.state()
            .windows()
            .iter()
            .all(|w| w.app_id.as_deref() != Some(APP_ID)),
        "the toplevel goes away when the event loop ends"
    );
}
