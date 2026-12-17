//! Slint platform for stormdesk's windows on Wayland, with no C libraries (#65, ADR-0009).
//!
//! Each Slint window is an xdg-shell toplevel. Slint's software renderer draws it into wl_shm
//! buffers at the output's integer scale. The platform talks to the compositor through the Rust
//! Wayland client (wayland-client without its C-library mode, and smithay-client-toolkit).
//! Keyboards are read with kbvm from the keymap the compositor sends, so neither libwayland-client
//! nor libxkbcommon is linked.
//!
//! What a window gets from the compositor:
//! - its size (configure), its scale (preferred buffer scale), and close requests;
//! - pointer motion, buttons and scrolling;
//! - keyboard focus, keys with repeat at the compositor's rate, and modifiers;
//! - cursor shapes, where the compositor offers wp_cursor_shape_v1;
//! - the clipboard and the primary selection, for copy and paste (`clipboard`);
//! - input methods, composing text into the focused field (`ime`).
//!
//! Screen readers see each window's accessible items on the AT-SPI bus, and can focus, press,
//! change and expand them (`access`).
//!
//! Slint takes one platform per process: [`install`] sets this one, and the calling thread is the
//! one that then creates and runs Slint's windows.

// The unit tests' Slint code carries #[allow(unsafe_code)], which `forbid` rejects.
#![cfg_attr(not(test), forbid(unsafe_code))]
#![cfg_attr(test, deny(unsafe_code))]

mod access;
mod clipboard;
mod ime;
mod keys;
mod window;

use std::cell::RefCell;
use std::io::Read;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::platform::{Clipboard, EventLoopProxy, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{EventLoopError, LogicalPosition, PlatformError, SharedString};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle, RegistrationToken, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{Window as XdgWindow, WindowConfigure, WindowHandler};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_data_device, delegate_output, delegate_pointer,
    delegate_primary_selection, delegate_registry, delegate_seat, delegate_shm, delegate_xdg_shell,
    delegate_xdg_window, registry_handlers,
};
use tracing::{debug, warn};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard};
use wayland_client::protocol::{wl_output, wl_pointer::WlPointer, wl_seat, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use keys::Keyboard;
use window::WlWindow;

/// Errors installing the platform.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no Wayland display: {0}")]
    Connect(#[from] wayland_client::ConnectError),
    #[error("the compositor does not offer {0}")]
    Missing(&'static str),
    #[error("wayland: {0}")]
    Wayland(String),
    #[error("this thread already has a Slint platform")]
    PlatformAlreadySet,
}

fn wayland(e: impl std::fmt::Display) -> Error {
    Error::Wayland(e.to_string())
}

/// Key repeat when the compositor does not say: 25 per second after 600 ms.
const DEFAULT_REPEAT: (i32, i32) = (25, 600);

/// What the windows share with the event loop: the globals that make surfaces, and the windows.
pub(crate) struct Shared {
    pub(crate) qh: QueueHandle<App>,
    pub(crate) compositor: CompositorState,
    pub(crate) xdg_shell: XdgShell,
    pub(crate) app_id: String,
    windows: RefCell<Vec<Weak<WlWindow>>>,
    cursor_shape: Option<CursorShapeManager>,
    pointer: RefCell<PointerFocus>,
    pub(crate) proxy: Proxy,
    next_window: std::cell::Cell<u64>,
    clipboard: RefCell<clipboard::Clipboards>,
    text_input: RefCell<ime::TextInput>,
}

/// The pointer, and the surface it is over since which enter.
#[derive(Default)]
struct PointerFocus {
    pointer: Option<WlPointer>,
    shape_device: Option<WpCursorShapeDeviceV1>,
    surface: Option<WlSurface>,
    serial: u32,
}

impl PointerFocus {
    fn show(&self, shape: Option<Shape>) {
        match (shape, &self.shape_device, &self.pointer) {
            (Some(shape), Some(device), _) => device.set_shape(self.serial, shape),
            (None, _, Some(pointer)) => pointer.set_cursor(self.serial, None, 0, 0),
            _ => {}
        }
    }
}

impl Shared {
    /// The live windows.
    fn windows(&self) -> Vec<Rc<WlWindow>> {
        let mut windows = self.windows.borrow_mut();
        windows.retain(|w| w.strong_count() > 0);
        windows.iter().filter_map(Weak::upgrade).collect()
    }

    fn window_for(&self, surface: &WlSurface) -> Option<Rc<WlWindow>> {
        self.windows().into_iter().find(|w| w.has_surface(surface))
    }

    fn window_by_id(&self, id: u64) -> Option<Rc<WlWindow>> {
        self.windows().into_iter().find(|w| w.id() == id)
    }

    /// A new window's id, for messages that name it from other threads.
    pub(crate) fn new_window_id(&self) -> u64 {
        let id = self.next_window.get() + 1;
        self.next_window.set(id);
        id
    }

    /// Show `shape` if the pointer is over `surface`.
    pub(crate) fn set_cursor(&self, surface: &WlSurface, shape: Option<Shape>) {
        let focus = self.pointer.borrow();
        if focus.surface.as_ref() == Some(surface) {
            focus.show(shape);
        }
    }
}

/// The event loop's state: what Wayland events are dispatched to.
pub(crate) struct App {
    shared: Rc<Shared>,
    handle: LoopHandle<'static, App>,
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    keyboard: Option<WlKeyboard>,
    keymap: Option<Keyboard>,
    key_focus: Option<Weak<WlWindow>>,
    /// Keys held down, with the text they were pressed with (their release sends the same).
    held: Vec<(u32, SharedString)>,
    /// Repeats per second and delay in milliseconds.
    repeat: (i32, i32),
    repeating: Option<RegistrationToken>,
    quit: bool,
}

impl App {
    fn focused(&self) -> Option<Rc<WlWindow>> {
        self.key_focus.as_ref().and_then(Weak::upgrade)
    }

    fn draw(&mut self) -> bool {
        let mut dirty = false;
        for w in self.shared.windows() {
            if w.draw(&self.shm) {
                w.update_access();
            }
            dirty |= w.is_dirty();
        }
        dirty
    }

    fn key(&mut self, code: u32, pressed: bool) {
        let Some(window) = self.focused() else {
            return;
        };
        if pressed {
            let Some(keymap) = &self.keymap else {
                return;
            };
            let Some(text) = keymap.text(code) else {
                return;
            };
            let repeats = keymap.repeats(code);
            self.held.retain(|(c, _)| *c != code);
            self.held.push((code, text.clone()));
            window.dispatch(WindowEvent::KeyPressed { text: text.clone() });
            self.stop_repeat();
            if repeats {
                self.start_repeat(text);
            }
        } else if let Some(i) = self.held.iter().position(|(c, _)| *c == code) {
            let (_, text) = self.held.remove(i);
            self.stop_repeat();
            window.dispatch(WindowEvent::KeyReleased { text });
        }
    }

    fn start_repeat(&mut self, text: SharedString) {
        let (rate, delay) = self.repeat;
        let (Ok(rate), Ok(delay)) = (u64::try_from(rate), u64::try_from(delay)) else {
            return;
        };
        if rate == 0 {
            return;
        }
        let interval = Duration::from_micros(1_000_000 / rate);
        let timer = Timer::from_duration(Duration::from_millis(delay));
        let inserted = self
            .handle
            .insert_source(timer, move |_, _, app: &mut App| match app.focused() {
                Some(w) => {
                    w.dispatch(WindowEvent::KeyPressRepeated { text: text.clone() });
                    TimeoutAction::ToDuration(interval)
                }
                None => TimeoutAction::Drop,
            });
        match inserted {
            Ok(token) => self.repeating = Some(token),
            Err(e) => warn!(%e, "no timer for key repeat"),
        }
    }

    fn stop_repeat(&mut self) {
        if let Some(token) = self.repeating.take() {
            self.handle.remove(token);
        }
    }

    /// Keyboard focus left: release what is held, so no key or modifier stays down in Slint.
    fn release_all(&mut self, window: &WlWindow) {
        self.stop_repeat();
        for (_, text) in std::mem::take(&mut self.held) {
            window.dispatch(WindowEvent::KeyReleased { text });
        }
    }
}

/// Linux input event codes (BTN_LEFT, BTN_RIGHT, BTN_MIDDLE) as Slint buttons.
fn slint_button(code: u32) -> PointerEventButton {
    match code {
        0x110 => PointerEventButton::Left,
        0x111 => PointerEventButton::Right,
        0x112 => PointerEventButton::Middle,
        _ => PointerEventButton::Other,
    }
}

/// A Wayland pointer event as the Slint window event it means.
fn slint_event(position: (f64, f64), kind: &PointerEventKind) -> WindowEvent {
    let position = LogicalPosition::new(position.0 as f32, position.1 as f32);
    match kind {
        PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
            WindowEvent::PointerMoved { position }
        }
        PointerEventKind::Leave { .. } => WindowEvent::PointerExited,
        PointerEventKind::Press { button, .. } => WindowEvent::PointerPressed {
            position,
            button: slint_button(*button),
        },
        PointerEventKind::Release { button, .. } => WindowEvent::PointerReleased {
            position,
            button: slint_button(*button),
        },
        // Wayland scrolls down with positive values; Slint scrolls the content down with
        // positive deltas, which is scrolling up.
        PointerEventKind::Axis {
            horizontal,
            vertical,
            ..
        } => WindowEvent::PointerScrolled {
            position,
            delta_x: -horizontal.absolute as f32,
            delta_y: -vertical.absolute as f32,
        },
    }
}

/// What reaches the event loop from other threads.
pub(crate) enum Message {
    Invoke(Box<dyn FnOnce() + Send>),
    /// A screen reader's request for the window with this id.
    Access(u64, access::Request),
    Quit,
}

/// Wakes the event loop from any thread.
#[derive(Clone)]
pub(crate) struct Proxy(Arc<Mutex<channel::Sender<Message>>>);

impl Proxy {
    pub(crate) fn send(&self, message: Message) -> Result<(), EventLoopError> {
        let sender = self
            .0
            .lock()
            .map_err(|_| EventLoopError::EventLoopTerminated)?;
        sender
            .send(message)
            .map_err(|_| EventLoopError::EventLoopTerminated)
    }
}

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        self.send(Message::Quit)
    }

    fn invoke_from_event_loop(
        &self,
        event: Box<dyn FnOnce() + Send>,
    ) -> Result<(), EventLoopError> {
        self.send(Message::Invoke(event))
    }
}

/// Ends the event loop of the thread the platform was installed on, from any thread.
#[derive(Clone)]
pub struct QuitHandle(Proxy);

impl std::fmt::Debug for QuitHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QuitHandle")
    }
}

impl QuitHandle {
    /// Ask the event loop to return. Does nothing once it has ended for good.
    pub fn quit(&self) {
        let _ = self.0.send(Message::Quit);
    }
}

struct WaylandPlatform {
    shared: Rc<Shared>,
    conn: Connection,
    run: RefCell<Option<(EventLoop<'static, App>, App)>>,
    proxy: Proxy,
    start: Instant,
}

impl Platform for WaylandPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = WlWindow::new(self.shared.clone());
        self.shared
            .windows
            .borrow_mut()
            .push(Rc::downgrade(&window));
        Ok(window)
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let taken = self.run.borrow_mut().take();
        let Some((mut event_loop, mut app)) = taken else {
            return Err(PlatformError::Other(
                "the event loop is already running".into(),
            ));
        };
        app.quit = false;
        let result = loop {
            slint::platform::update_timers_and_animations();
            let animating = app.draw();
            if let Err(e) = self.conn.flush() {
                break Err(PlatformError::Other(format!("wayland: {e}")));
            }
            if app.quit {
                break Ok(());
            }
            let next_timer = slint::platform::duration_until_next_timer_update();
            let wait = if animating {
                Some(next_timer.map_or(FRAME, |t| t.min(FRAME)))
            } else {
                next_timer
            };
            if let Err(e) = event_loop.dispatch(wait, &mut app) {
                break Err(PlatformError::Other(format!("wayland: {e}")));
            }
        };
        *self.run.borrow_mut() = Some((event_loop, app));
        result
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(self.proxy.clone()))
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        self.shared
            .clipboard
            .borrow_mut()
            .set(&self.shared.qh, text, &clipboard);
        if let Err(e) = self.conn.flush() {
            warn!(%e, "copy");
        }
    }

    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        self.shared.clipboard.borrow().text(&self.conn, &clipboard)
    }
}

/// How long the loop waits between frames while something animates.
const FRAME: Duration = Duration::from_millis(16);

/// Connect to the compositor named by the environment (`WAYLAND_DISPLAY`) and install the
/// platform (see [`install`]). `app_id` is the windows' xdg-shell app id.
pub fn install_from_env(app_id: &str) -> Result<QuitHandle, Error> {
    install(Connection::connect_to_env()?, app_id)
}

/// Install the platform, with windows on `conn`'s compositor. Once per process; the calling thread
/// runs Slint.
pub fn install(conn: Connection, app_id: &str) -> Result<QuitHandle, Error> {
    let (globals, queue) = registry_queue_init::<App>(&conn).map_err(wayland)?;
    let qh = queue.handle();
    let compositor =
        CompositorState::bind(&globals, &qh).map_err(|_| Error::Missing("wl_compositor"))?;
    let xdg_shell = XdgShell::bind(&globals, &qh).map_err(|_| Error::Missing("xdg_wm_base"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|_| Error::Missing("wl_shm"))?;
    let cursor_shape = CursorShapeManager::bind(&globals, &qh).ok();

    let event_loop: EventLoop<'static, App> = EventLoop::try_new().map_err(wayland)?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| wayland(e.error))?;
    let (sender, receiver) = channel::channel();
    event_loop
        .handle()
        .insert_source(receiver, |event, _, app: &mut App| {
            if let channel::Event::Msg(message) = event {
                match message {
                    Message::Invoke(f) => f(),
                    Message::Access(id, request) => {
                        if let Some(w) = app.shared.window_by_id(id) {
                            w.access_request(request);
                        }
                    }
                    Message::Quit => app.quit = true,
                }
            }
        })
        .map_err(|e| wayland(e.error))?;
    let proxy = Proxy(Arc::new(Mutex::new(sender)));

    let shared = Rc::new(Shared {
        qh: qh.clone(),
        compositor,
        xdg_shell,
        app_id: app_id.to_owned(),
        windows: RefCell::new(Vec::new()),
        cursor_shape,
        pointer: RefCell::new(PointerFocus::default()),
        proxy: proxy.clone(),
        next_window: std::cell::Cell::new(0),
        clipboard: RefCell::new(clipboard::Clipboards::bind(&globals, &qh)),
        text_input: RefCell::new(ime::TextInput::bind(&globals, &qh)),
    });

    let app = App {
        shared: shared.clone(),
        handle: event_loop.handle(),
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm,
        keyboard: None,
        keymap: None,
        key_focus: None,
        held: Vec::new(),
        repeat: DEFAULT_REPEAT,
        repeating: None,
        quit: false,
    };
    slint::platform::set_platform(Box::new(WaylandPlatform {
        shared,
        conn,
        run: RefCell::new(Some((event_loop, app))),
        proxy: proxy.clone(),
        start: Instant::now(),
    }))
    .map_err(|_| Error::PlatformAlreadySet)?;
    Ok(QuitHandle(proxy))
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        factor: i32,
    ) {
        if let Some(w) = self.shared.window_for(surface) {
            w.set_scale(u32::try_from(factor).unwrap_or(1));
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &XdgWindow) {
        if let Some(w) = self.shared.window_for(window.wl_surface()) {
            w.dispatch(WindowEvent::CloseRequested);
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &XdgWindow,
        configure: WindowConfigure,
        _: u32,
    ) {
        if let Some(w) = self.shared.window_for(window.wl_surface()) {
            let (width, height) = configure.new_size;
            w.configure((width.map(|n| n.get()), height.map(|n| n.get())));
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = Some(seat.get_keyboard(qh, ()));
            self.shared.clipboard.borrow_mut().add_seat(qh, &seat);
            self.shared.text_input.borrow_mut().add_seat(qh, &seat);
        }
        if capability == Capability::Pointer && self.shared.pointer.borrow().pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => {
                    let device = self
                        .shared
                        .cursor_shape
                        .as_ref()
                        .map(|m| m.get_shape_device(&pointer, qh));
                    let mut focus = self.shared.pointer.borrow_mut();
                    focus.pointer = Some(pointer);
                    focus.shape_device = device;
                }
                Err(e) => warn!(%e, "no pointer"),
            }
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Keyboard => {
                if let Some(w) = self.focused() {
                    self.release_all(&w);
                }
                self.key_focus = None;
                if let Some(k) = self.keyboard.take() {
                    k.release();
                }
            }
            Capability::Pointer => {
                let mut focus = self.shared.pointer.borrow_mut();
                if let Some(d) = focus.shape_device.take() {
                    d.destroy();
                }
                if let Some(p) = focus.pointer.take() {
                    p.release();
                }
                focus.surface = None;
            }
            _ => {}
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            let Some(window) = self.shared.window_for(&e.surface) else {
                continue;
            };
            match e.kind {
                PointerEventKind::Press { serial, .. } => {
                    self.shared.clipboard.borrow_mut().input(serial);
                }
                PointerEventKind::Enter { serial } => {
                    let mut focus = self.shared.pointer.borrow_mut();
                    focus.surface = Some(e.surface.clone());
                    focus.serial = serial;
                    focus.show(window.cursor());
                }
                PointerEventKind::Leave { .. } => {
                    self.shared.pointer.borrow_mut().surface = None;
                }
                _ => {}
            }
            window.dispatch(slint_event(e.position, &e.kind));
        }
    }
}

impl Dispatch<WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format != WEnum::Value(KeymapFormat::XkbV1) {
                    warn!(?format, "a keymap format other than XKB");
                    return;
                }
                let mut text = Vec::new();
                let read = std::fs::File::from(fd)
                    .take(u64::from(size))
                    .read_to_end(&mut text);
                match read
                    .map_err(|e| e.to_string())
                    .and_then(|_| Keyboard::from_keymap(&text).map_err(|e| e.to_string()))
                {
                    Ok(keymap) => app.keymap = Some(keymap),
                    Err(e) => warn!(%e, "the compositor's keymap"),
                }
            }
            wl_keyboard::Event::Enter {
                surface, serial, ..
            } => {
                app.shared.clipboard.borrow_mut().input(serial);
                if let Some(w) = app.shared.window_for(&surface) {
                    app.key_focus = Some(Rc::downgrade(&w));
                    w.dispatch(WindowEvent::WindowActiveChanged(true));
                    w.access_focus(true);
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                if let Some(w) = app.focused() {
                    app.release_all(&w);
                    w.dispatch(WindowEvent::WindowActiveChanged(false));
                    w.access_focus(false);
                }
                app.key_focus = None;
            }
            wl_keyboard::Event::Key {
                key, state, serial, ..
            } => match state {
                WEnum::Value(KeyState::Pressed) => {
                    app.shared.clipboard.borrow_mut().input(serial);
                    app.key(key, true);
                }
                WEnum::Value(KeyState::Released) => app.key(key, false),
                _ => {}
            },
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(keymap) = &mut app.keymap {
                    keymap.set_modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                debug!(rate, delay, "key repeat");
                app.repeat = (rate, delay);
            }
            _ => {}
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_pointer!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);
delegate_data_device!(App);
delegate_primary_selection!(App);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_buttons() {
        assert_eq!(slint_button(0x110), PointerEventButton::Left, "left");
        assert_eq!(slint_button(0x111), PointerEventButton::Right, "right");
        assert_eq!(slint_button(0x112), PointerEventButton::Middle, "middle");
        assert_eq!(slint_button(0x113), PointerEventButton::Other, "others");
    }

    #[test]
    fn press_keeps_position_and_button() {
        let press = PointerEventKind::Press {
            time: 0,
            button: 0x110,
            serial: 1,
        };
        assert_eq!(
            slint_event((12.0, 20.0), &press),
            WindowEvent::PointerPressed {
                position: LogicalPosition::new(12.0, 20.0),
                button: PointerEventButton::Left,
            },
            "a press is a press where it happened"
        );
        let leave = PointerEventKind::Leave { serial: 2 };
        assert_eq!(
            slint_event((0.0, 0.0), &leave),
            WindowEvent::PointerExited,
            "leaving is an exit"
        );
    }
}
