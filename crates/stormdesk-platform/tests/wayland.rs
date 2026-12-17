//! stormdesk-platform against the headless compositor: a Slint window opens as a toplevel at its
//! preferred size, takes clicks and typing (with Shift and key repeat), copies and pastes through
//! the clipboard and the primary selection, takes text from an input method, draws its own frame
//! (moved by its title bar, closed by its button), follows a fractional scale, takes touch, shows
//! image cursors, and drags text to another window.
//!
//! The image cursor is a Slint experimental feature; `build.rs` turns it on for this crate.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use i_slint_core::data_transfer::DataTransfer;
use slint::{ComponentHandle, SharedString};
use smithay_client_toolkit::reexports::protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};
use stormdesk_compositor::headless::{Headless, SelectionTarget};
use stormdesk_compositor::state::PointerCursor;
use stormdesk_compositor::state::WindowInfo;
use stormdesk_platform::QuitHandle;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle};

const LIMIT: Duration = Duration::from_secs(20);
/// The fallback frame: borders on every side and a title bar on top (#71).
const BORDER: f64 = 4.0;
const HEADER: f64 = 24.0;
const APP_ID: &str = "platform-test";

// Linux input event codes.
const BTN_LEFT: u32 = 0x110;
const BTN_MIDDLE: u32 = 0x112;
const KEY_LEFTCTRL: u32 = 29;
const KEY_C: u32 = 46;
const KEY_V: u32 = 47;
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
        in property <image> cursor;
        in property <data-transfer> payload;
        callback clicked(int);
        callback edited(string);
        callback drag-done(DragAction);
        TouchArea {
            x: 0; y: 0; width: 200px; height: 100px;
            mouse-cursor: MouseCursor.custom(root.cursor, 2, 3);
            clicked => {
                root.clicks += 1;
                root.clicked(root.clicks);
            }
        }
        DragArea {
            x: 200px; y: 0; width: 100px; height: 100px;
            data: root.payload;
            allow-copy: true;
            drag-finished(action) => { root.drag-done(action); }
        }
        TextInput {
            x: 0; y: 100px; width: 300px; height: 100px;
            edited => { root.edited(self.text); }
        }
    }

    export component DropWindow inherits Window {
        title: "drop target";
        preferred-width: 200px;
        preferred-height: 100px;
        callback got(data-transfer);
        DropArea {
            can-drop(event) => { return event.proposed-action; }
            dropped(event) => {
                root.got(event.data);
                return event.proposed-action;
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Event {
    Clicked(i32),
    Edited(String),
    /// Text dropped on the drop window, and how the source heard the drag end.
    Dropped(String),
    DragDone(String),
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
        // This test is of the frame the window draws itself (#71): the compositor offers none.
        comp.withdraw_server_decorations();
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

    /// The test window (not the drop window, which is the same app's).
    fn window(&self) -> Option<WindowInfo> {
        self.comp.state().windows().into_iter().find(|w| {
            w.app_id.as_deref() == Some(APP_ID) && w.title.as_deref() == Some("platform test")
        })
    }

    /// Serve the client until the window is mapped with its content at its preferred size.
    #[track_caller]
    fn mapped(&mut self) -> WindowInfo {
        let ok = self
            .comp
            .run_until(LIMIT, |s| {
                s.windows().iter().any(|w| {
                    w.app_id.as_deref() == Some(APP_ID) && w.surface_size == Some((300, 200))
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

    /// Where the window's content starts, inside its frame.
    fn content(&self) -> (f64, f64) {
        let g = self.window().unwrap().geometry;
        (f64::from(g.x) + BORDER, f64::from(g.y) + BORDER + HEADER)
    }

    fn press(&mut self, at: (f64, f64)) {
        let t = self.tick();
        self.comp.state_mut().pointer_motion(at, t);
        let t = self.tick();
        self.comp.state_mut().pointer_button(BTN_LEFT, true, t);
        self.comp.dispatch(Duration::from_millis(10)).unwrap();
    }

    /// Move the held pointer to `to` in steps, serving the client between them.
    fn drag_to(&mut self, from: (f64, f64), to: (f64, f64)) {
        for i in 1..=10 {
            let f = f64::from(i) / 10.0;
            let t = self.tick();
            let at = (from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
            self.comp.state_mut().pointer_motion(at, t);
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    fn release(&mut self) {
        let t = self.tick();
        self.comp.state_mut().pointer_button(BTN_LEFT, false, t);
        self.comp.dispatch(Duration::from_millis(10)).unwrap();
    }

    /// Serve the client until `done` holds of the compositor.
    #[track_caller]
    fn until(&mut self, what: &str, done: impl FnMut(&stormdesk_compositor::state::State) -> bool) {
        let ok = self.comp.run_until(LIMIT, done).unwrap();
        assert!(ok, "{what}: {:?}", self.comp.state().windows());
    }

    /// Serve the client until it reports an event satisfying `want`.
    /// Save what the output shows as `<STORMDESK_SHOTS>/<name>.png`, when that is set.
    fn shot(&mut self, name: &str) {
        let Some(dir) = std::env::var_os("STORMDESK_SHOTS") else {
            return;
        };
        // An event reaches the test before the window draws what it changed: serve the client a
        // little so that frame is committed.
        let settle = Instant::now() + Duration::from_millis(200);
        while Instant::now() < settle {
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
        let image = self.comp.state().screenshot();
        let mut rgba = Vec::with_capacity(image.bytes.len());
        for y in 0..image.height {
            for x in 0..image.width {
                let p = image.argb(x, y).unwrap_or(0);
                rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 255]);
            }
        }
        std::fs::create_dir_all(&dir).unwrap();
        let file =
            std::fs::File::create(std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(
            std::io::BufWriter::new(file),
            image.width as u32,
            image.height as u32,
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgba)
            .unwrap();
    }

    #[track_caller]
    fn wait_for(&mut self, mut want: impl FnMut(&Event) -> bool) -> Event {
        let end = Instant::now() + LIMIT;
        let mut skipped = Vec::new();
        loop {
            while let Ok(e) = self.events.try_recv() {
                if want(&e) {
                    return e;
                }
                skipped.push(e);
            }
            assert!(
                Instant::now() < end,
                "no matching event from the client; it sent {skipped:?}"
            );
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    fn tick(&mut self) -> u32 {
        self.time += 10;
        self.time
    }

    fn click(&mut self, at: (f64, f64)) {
        self.click_with(BTN_LEFT, at);
    }

    fn click_with(&mut self, button: u32, at: (f64, f64)) {
        let t = self.tick();
        self.comp.state_mut().pointer_motion(at, t);
        let t = self.tick();
        self.comp.state_mut().pointer_button(button, true, t);
        let t = self.tick();
        self.comp.state_mut().pointer_button(button, false, t);
        self.comp.dispatch(Duration::from_millis(10)).unwrap();
    }

    /// Ctrl and `code`, pressed and released.
    fn ctrl(&mut self, code: u32) {
        self.key(KEY_LEFTCTRL, true);
        self.key(code, true);
        self.key(code, false);
        self.key(KEY_LEFTCTRL, false);
    }

    /// Serve the client until the selection it holds on `target` satisfies `want`.
    #[track_caller]
    fn selection(&mut self, target: SelectionTarget, want: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + LIMIT;
        loop {
            let text = self
                .comp
                .selection_text(target, Duration::from_secs(2))
                .unwrap();
            if let Some(text) = text.filter(|t| want(t)) {
                return text;
            }
            assert!(Instant::now() < end, "the client's {target:?} selection");
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
    }

    fn key(&mut self, code: u32, pressed: bool) {
        let t = self.tick();
        self.comp.state_mut().key(code, pressed, t);
        self.comp.dispatch(Duration::from_millis(10)).unwrap();
    }

    /// End the client's event loop if it still runs, and serve it until its thread is done.
    fn finish(mut self) -> Headless {
        self.quit.quit();
        let end = Instant::now() + LIMIT;
        while !self.thread.is_finished() {
            assert!(Instant::now() < end, "the client's thread ends");
            self.comp.dispatch(Duration::from_millis(10)).unwrap();
        }
        self.thread.join().unwrap();
        self.comp
    }
}

/// What the test's input method saw, reported to the test.
#[derive(Debug, PartialEq)]
enum ImeSaw {
    /// Activated on a field holding this text, with the cursor at this byte.
    Active(String, u32),
}

/// The input method's state: what the compositor last sent, applied on `done`.
#[derive(Default)]
struct Ime {
    pending: (bool, Option<(String, u32)>),
    active: bool,
    surrounding: Option<(String, u32)>,
    dones: u32,
}

impl Dispatch<ZwpInputMethodV2, ()> for Ime {
    fn event(
        ime: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => ime.pending = (true, None),
            zwp_input_method_v2::Event::Deactivate => ime.pending = (false, None),
            zwp_input_method_v2::Event::SurroundingText { text, cursor, .. } => {
                ime.pending.1 = Some((text, cursor));
            }
            zwp_input_method_v2::Event::Done => {
                ime.dones += 1;
                let (active, surrounding) = std::mem::take(&mut ime.pending);
                ime.active = active;
                ime.surrounding = surrounding;
                ime.pending.0 = active;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Ime {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(Ime: ignore WlSeat);
wayland_client::delegate_noop!(Ime: ZwpInputMethodManagerV2);

/// An input method on its own connection: once active on a field, it composes "ka", then
/// replaces the 7 bytes before the cursor with "か" (committing it).
fn run_input_method(stream: std::os::unix::net::UnixStream, saw: Sender<ImeSaw>) {
    let conn = Connection::from_socket(stream).unwrap();
    let (globals, mut queue) = registry_queue_init::<Ime>(&conn).unwrap();
    let qh = queue.handle();
    let seat: WlSeat = globals.bind(&qh, 1..=7, ()).unwrap();
    let manager: ZwpInputMethodManagerV2 = globals.bind(&qh, 1..=1, ()).unwrap();
    let im = manager.get_input_method(&seat, &qh, ());
    let mut ime = Ime::default();
    let end = Instant::now() + LIMIT;
    while !(ime.active && ime.surrounding.is_some()) {
        assert!(Instant::now() < end, "the input method is activated");
        queue.blocking_dispatch(&mut ime).unwrap();
    }
    let (text, cursor) = ime.surrounding.clone().unwrap();
    saw.send(ImeSaw::Active(text, cursor)).unwrap();
    im.set_preedit_string("ka".into(), 2, 2);
    im.commit(ime.dones);
    im.delete_surrounding_text(7, 0);
    im.commit_string("か".into());
    im.commit(ime.dones);
    conn.flush().unwrap();
    // Stay registered until the compositor goes away.
    while queue.blocking_dispatch(&mut ime).is_ok() {}
}

fn run_window(stream: std::os::unix::net::UnixStream, tx: Sender<Event>, quit: Sender<QuitHandle>) {
    let conn = Connection::from_socket(stream).unwrap();
    quit.send(stormdesk_platform::install(conn, APP_ID).unwrap())
        .unwrap();
    let w = TestWindow::new().unwrap();
    w.set_cursor(cursor_image());
    w.set_payload(DataTransfer::from(SharedString::from("dragged")));
    let done = tx.clone();
    w.on_drag_done(move |a| {
        let _ = done.send(Event::DragDone(format!("{a:?}")));
    });
    let clicked = tx.clone();
    w.on_clicked(move |n| {
        let _ = clicked.send(Event::Clicked(n));
    });
    let edited = tx.clone();
    w.on_edited(move |s| {
        let _ = edited.send(Event::Edited(s.to_string()));
    });
    DROP_EVENTS.with(|d| *d.borrow_mut() = Some(tx.clone()));
    w.run().unwrap();
    let _ = tx.send(Event::Done);
}

thread_local! {
    /// The drop window, once the test opens it, and where it reports to.
    static DROP_WINDOW: std::cell::RefCell<Option<DropWindow>> = const { std::cell::RefCell::new(None) };
    static DROP_EVENTS: std::cell::RefCell<Option<Sender<Event>>> = const { std::cell::RefCell::new(None) };
}

/// Open the drop window, from the client's event loop.
fn open_drop_window() {
    let w = DropWindow::new().unwrap();
    w.on_got(|data| {
        let text = data.plain_text().map(|t| t.to_string()).unwrap_or_default();
        DROP_EVENTS.with(|d| {
            if let Some(tx) = d.borrow().as_ref() {
                let _ = tx.send(Event::Dropped(text));
            }
        });
    });
    w.show().unwrap();
    DROP_WINDOW.with(|d| *d.borrow_mut() = Some(w));
}

/// A 16x16 cursor image.
fn cursor_image() -> slint::Image {
    let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(16, 16);
    for p in buffer.make_mut_slice() {
        *p = slint::Rgba8Pixel {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
    }
    slint::Image::from_rgba8(buffer)
}

// Slint takes one platform per process, so one test drives one window through every step.
#[test]
fn a_window_on_the_platform() {
    // The platform's debug log shows with a failure.
    let _ = tracing_subscriber::fmt()
        .with_env_filter("stormdesk_platform=debug")
        .with_test_writer()
        .try_init();
    let mut client = Client::start();
    let w = client.mapped();
    assert_eq!(
        w.title.as_deref(),
        Some("platform test"),
        "the window's title"
    );
    // The compositor here offers no decorations, so the window draws its frame: borders and a title
    // bar around the 300x200 content (#71).
    let g = w.geometry;
    assert_eq!(
        (g.w, g.h),
        (
            300 + 2 * BORDER as i32,
            200 + 2 * BORDER as i32 + HEADER as i32
        ),
        "the window's geometry takes in its frame"
    );
    // Dragging the title bar moves the window, here right and down, out from under where the
    // drop window will open.
    let title = (
        f64::from(g.x) + 100.0,
        f64::from(g.y) + BORDER + HEADER / 2.0,
    );
    client.press(title);
    // The move starts once the client asks for it; the pointer moves after that.
    client.until("the title bar starts a move", |s| s.grabbing());
    client.drag_to(title, (title.0 + 100.0, title.1 + 50.0));
    client.release();
    client.until("the title bar moves the window", |s| {
        s.windows().iter().any(|w| {
            w.app_id.as_deref() == Some(APP_ID)
                && (w.geometry.x, w.geometry.y) == (g.x + 100, g.y + 50)
        })
    });
    let o = client.content();
    client.shot("1-framed-and-moved");
    // The title lies over the title bar: a 24-pixel-high surface left of the buttons, above the
    // bar's own surface in the stack.
    {
        let s = client.comp.state();
        let id = s
            .windows()
            .iter()
            .find(|w| w.title.as_deref() == Some("platform test"))
            .map(|w| w.id)
            .unwrap();
        let surfaces = s.window_surfaces(id);
        let bar = surfaces
            .iter()
            .position(|&(at, size)| at == (0, -24) && size == Some((300, 24)));
        let title = surfaces
            .iter()
            .position(|&(at, size)| at == (0, -24) && size == Some((300 - 72, 24)));
        assert!(
            matches!((bar, title), (Some(b), Some(t)) if t > b),
            "the title is stacked above the title bar: {surfaces:?}"
        );
    }

    // The title bar shows the window's title (#77): light text on the dark bar, left of the
    // buttons. Without it the bar is one dark colour there.
    client.until("the title bar shows the title", |s| {
        let shot = s.screenshot();
        let mut light = 0;
        for y in (o.1 - HEADER) as i32..o.1 as i32 {
            for x in o.0 as i32..(o.0 + 200.0) as i32 {
                let p = shot.argb(x, y).unwrap_or(0);
                let (r, g, b) = ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
                if r + g + b > 3 * 0xa0 {
                    light += 1;
                }
            }
        }
        light > 30
    });

    // Clicks reach Slint.
    let top = (o.0 + 150.0, o.1 + 50.0);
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
    // A tap counts as a click too (#72).
    let t = client.tick();
    client.comp.state_mut().touch_down(0, top, t);
    let t = client.tick();
    client.comp.state_mut().touch_up(0, t);
    assert_eq!(
        client.wait_for(|e| matches!(e, Event::Clicked(_))),
        Event::Clicked(3),
        "a tap clicks"
    );

    // The pointer over the click area shows its image cursor, over text the text shape (#73).
    client.click(top);
    client.wait_for(|e| *e == Event::Clicked(4));
    client.until("the image cursor shows", |s| {
        s.pointer_cursor() == PointerCursor::Image(Some((16, 16)))
    });

    client.click((o.0 + 150.0, o.1 + 150.0));
    client.until("the text cursor shows", |s| {
        s.pointer_cursor() == PointerCursor::Named("text".into())
    });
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

    // Copy: Ctrl+A selects all of it and Ctrl+C puts it on the clipboard, for the compositor to
    // read (#69).
    client.ctrl(KEY_A);
    client.ctrl(KEY_C);
    let copied = client.selection(SelectionTarget::Clipboard, |t| t.len() >= 5);
    assert!(
        copied.starts_with("Hi") && copied[2..].chars().all(|c| c == 'a'),
        "the clipboard holds the text: {copied:?}"
    );

    // Paste: with the clipboard holding "pasted", Ctrl+A and Ctrl+V replace the text with it.
    client
        .comp
        .state_mut()
        .set_selection_text(SelectionTarget::Clipboard, "pasted");
    client.ctrl(KEY_A);
    client.ctrl(KEY_V);
    client.wait_for(|e| *e == Event::Edited("pasted".into()));

    // Primary selection: a double-click selects the word, which becomes the primary selection.
    let word = (o.0 + 10.0, o.1 + 108.0);
    client.click(word);
    client.click(word);
    let selected = client.selection(SelectionTarget::Primary, |t| t == "pasted");
    assert_eq!(
        selected, "pasted",
        "the selected word is the primary selection"
    );

    // And a middle click pastes the primary selection where it clicks: at the end here.
    client
        .comp
        .state_mut()
        .set_selection_text(SelectionTarget::Primary, " middle");
    client.click_with(BTN_MIDDLE, (o.0 + 290.0, o.1 + 108.0));
    client.wait_for(|e| *e == Event::Edited("pasted middle".into()));

    // An input method: once it registers, the focused field turns text input on and sends its
    // text and cursor; what the input method composes and commits reaches the field (#70).
    // Only a process the compositor allows may be the input method (#75): here, the test's own.
    client
        .comp
        .state_mut()
        .allow_input_method(std::process::id());
    let stream = client.comp.connect().unwrap();
    let (saw_tx, saw) = channel();
    let ime = std::thread::spawn(move || run_input_method(stream, saw_tx));
    let end = Instant::now() + LIMIT;
    let active = loop {
        if let Ok(s) = saw.try_recv() {
            break s;
        }
        assert!(
            Instant::now() < end && !ime.is_finished(),
            "the input method is activated"
        );
        client.comp.dispatch(Duration::from_millis(10)).unwrap();
    };
    assert_eq!(
        active,
        ImeSaw::Active("pasted middle".into(), 13),
        "the input method sees the field's text and cursor"
    );
    client.wait_for(|e| *e == Event::Edited("pastedか".into()));
    client.shot("2-typed-and-composed");

    // Drag-and-drop: text dragged from the drag area to another window is dropped there, and the
    // source hears it was copied (#73).
    slint::invoke_from_event_loop(open_drop_window).unwrap();
    client.until("the drop window maps", |s| {
        s.windows()
            .iter()
            .any(|w| w.title.as_deref() == Some("drop target") && w.surface_size.is_some())
    });
    let target = client
        .comp
        .state()
        .windows()
        .into_iter()
        .find(|w| w.title.as_deref() == Some("drop target"))
        .unwrap()
        .geometry;
    // Pressing on the drag area raises the test window, so the drop goes where the drop window
    // shows beside it: its content's left side, left of the test window.
    let source = (o.0 + 250.0, o.1 + 50.0);
    let drop_at = (
        f64::from(target.x) + BORDER + 20.0,
        f64::from(target.y) + f64::from(target.h) / 2.0 + HEADER / 2.0,
    );
    let raised = client.window().unwrap().geometry;
    assert!(
        drop_at.0 < f64::from(raised.x),
        "the drop point {drop_at:?} is clear of the test window {raised:?}"
    );
    let drags = client.comp.state().drags_started();
    client.press(source);
    client.drag_to(source, drop_at);
    client.until("the drag goes through the compositor", |s| {
        s.drags_started() == drags + 1
    });
    // A drop counts once the compositor has the target's answer: release only after that.
    client.until("the drop window takes the drag", |s| s.drag_accepted());
    client.release();
    assert_eq!(
        client.wait_for(|e| matches!(e, Event::Dropped(_))),
        Event::Dropped("dragged".into())
    );
    assert_eq!(
        client.wait_for(|e| matches!(e, Event::DragDone(_))),
        Event::DragDone("Copy".into())
    );
    client.shot("3-dropped");

    // A fractional scale: the window draws 1.5 pixels per logical pixel and is shown at its
    // logical size (#72).
    client.comp.state_mut().set_output_scale(1.5);
    client.until("the window draws at 1.5", |s| {
        s.windows().iter().any(|w| {
            w.app_id.as_deref() == Some(APP_ID)
                && w.title.as_deref() == Some("platform test")
                && w.buffer_pixels == Some((450, 300))
                && w.surface_size == Some((300, 200))
        })
    });
    client.shot("4-scale-1.5");
    // And back to 1: the output is its full size again, so the close button is on it.
    client.comp.state_mut().set_output_scale(1.0);
    client.until("the window draws at 1 again", |s| {
        s.windows().iter().any(|w| {
            w.app_id.as_deref() == Some(APP_ID)
                && w.title.as_deref() == Some("platform test")
                && w.buffer_pixels == Some((300, 200))
        })
    });

    // The frame's close button closes the window; with no window left the event loop ends.
    let o = client.content();
    slint::invoke_from_event_loop(|| {
        DROP_WINDOW.with(|d| {
            if let Some(w) = d.borrow_mut().take() {
                let _ = w.hide();
            }
        });
    })
    .unwrap();
    client.click((o.0 + 300.0 - HEADER / 2.0, o.1 - HEADER / 2.0));
    client.wait_for(|e| *e == Event::Done);
    let mut comp = client.finish();
    // The client's last requests may still be unread when its thread ends.
    let gone = comp
        .run_until(LIMIT, |s| {
            s.windows()
                .iter()
                .all(|w| w.app_id.as_deref() != Some(APP_ID))
        })
        .unwrap();
    assert!(gone, "the toplevel goes away when the event loop ends");
    // Closing the compositor ends the input method's connection, and its thread.
    drop(comp);
    ime.join().unwrap();
}
