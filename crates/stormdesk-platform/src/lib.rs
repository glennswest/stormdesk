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
//! - input methods, composing text into the focused field (`ime`);
//! - touch, as Slint touch points;
//! - drag-and-drop to and from other windows and applications (`dnd`).
//!
//! A window draws its own frame where the compositor draws none, at the compositor's scale,
//! fractional ones included (`window`); cursors are named shapes or images (`cursor`).
//!
//! Screen readers see each window's accessible items on the AT-SPI bus, and can focus, press,
//! change and expand them (`access`).
//!
//! The screens that say what machine this is have the operating system's name and logo (`os`).
//!
//! Windows follow the user's settings, the light or dark scheme among them (`settings`).
//!
//! Slint takes one platform per process: [`install`] sets this one, and the calling thread is the
//! one that then creates and runs Slint's windows.

// Slint's generated code (the window title, #77) carries #[allow(unsafe_code)], which `forbid`
// rejects; `deny` still blocks any unsafe we write ourselves, as in the shell.
#![deny(unsafe_code)]

mod access;
mod clipboard;
mod cursor;
mod dnd;
mod ime;
pub mod keys;
pub mod os;
pub mod picture;
pub mod settings;
mod title;
mod window;

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use i_slint_core::input::{TouchHistory, TouchPhase};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use slint::platform::{Clipboard, EventLoopProxy, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, EventLoopError, LogicalPosition, PlatformError, SharedString};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle, RegistrationToken, channel};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    WpCursorShapeDeviceV1,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::subcompositor::SubcompositorState;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{Window as XdgWindow, WindowConfigure, WindowHandler};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_data_device, delegate_output, delegate_pointer,
    delegate_primary_selection, delegate_registry, delegate_seat, delegate_shm,
    delegate_subcompositor, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
    registry_handlers,
};
use tracing::{debug, warn};
use wayland_client::backend::WaylandError;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard};
use wayland_client::protocol::{
    wl_output, wl_pointer::WlPointer, wl_seat, wl_shm::WlShm, wl_surface::WlSurface,
    wl_touch::WlTouch,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use cursor::Cursor;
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
    pub(crate) pointer: RefCell<PointerFocus>,
    pub(crate) proxy: Proxy,
    next_window: std::cell::Cell<u64>,
    pub(crate) clipboard: RefCell<clipboard::Clipboards>,
    text_input: RefCell<ime::TextInput>,
    /// For window frames (#71), fractional scales (#72), and image cursors and drag icons (#73).
    pub(crate) subcompositor: Option<Arc<SubcompositorState>>,
    pub(crate) fractional_scale: Option<WpFractionalScaleManagerV1>,
    pub(crate) viewporter: Option<WpViewporter>,
    pub(crate) pictures: RefCell<Option<SlotPool>>,
    cursor_surface: WlSurface,
    wl_shm: WlShm,
    /// The cursor theme, once a named cursor was wanted with no cursor-shape-v1 (#76); `Some(None)`
    /// when it could not be loaded.
    themed: RefCell<Option<Option<cursor::Themed>>>,
    pub(crate) conn: Connection,
    pub(crate) drags: RefCell<dnd::Drags>,
    /// The adapter the next window Slint asks for gets, instead of a toplevel (see
    /// [`Shared::make_offscreen`]).
    next_adapter: RefCell<Option<Rc<dyn WindowAdapter>>>,
    /// The activation token this program was started with, until a window has used it.
    pub(crate) activation: RefCell<Option<(XdgActivationV1, String)>>,
}

/// The pointer, the surface it is over since which enter, and the window whose frame it is on.
#[derive(Default)]
pub(crate) struct PointerFocus {
    pointer: Option<WlPointer>,
    shape_device: Option<WpCursorShapeDeviceV1>,
    pub(crate) seat: Option<wl_seat::WlSeat>,
    surface: Option<WlSurface>,
    serial: u32,
    frame: Option<Weak<WlWindow>>,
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

    /// Make a Slint component whose window is `adapter`, drawn by us and never a toplevel (the
    /// window titles, #77). `None` if Slint cannot make it.
    pub(crate) fn make_offscreen<C: ComponentHandle>(
        &self,
        adapter: &Rc<title::Offscreen>,
        make: impl FnOnce() -> Result<C, PlatformError>,
    ) -> Option<C> {
        *self.next_adapter.borrow_mut() = Some(adapter.clone() as Rc<dyn WindowAdapter>);
        let made = make();
        // Slint asks for a component's window when it is first used: use it while the adapter
        // waits, so the component gets it.
        let made = made.inspect(|c| {
            let _ = c.window();
        });
        let unused = self.next_adapter.borrow_mut().take().is_some();
        match made {
            Ok(c) if !unused => Some(c),
            Ok(_) => {
                warn!("Slint made a window title without asking for its window");
                None
            }
            Err(e) => {
                warn!(%e, "no window title");
                None
            }
        }
    }

    /// A new window's id, for messages that name it from other threads.
    pub(crate) fn new_window_id(&self) -> u64 {
        let id = self.next_window.get() + 1;
        self.next_window.set(id);
        id
    }

    /// Show `cursor` if the pointer is over `surface`.
    pub(crate) fn set_cursor(&self, surface: &WlSurface, cursor: &Cursor) {
        if self.pointer.borrow().surface.as_ref() == Some(surface) {
            self.show_cursor(cursor);
        }
    }

    /// Show `cursor` as the pointer's.
    fn show_cursor(&self, cursor: &Cursor) {
        let focus = self.pointer.borrow();
        let Some(pointer) = &focus.pointer else {
            return;
        };
        match cursor {
            Cursor::Hidden => pointer.set_cursor(focus.serial, None, 0, 0),
            Cursor::Shape(shape) => {
                if let Some(device) = &focus.shape_device {
                    device.set_shape(focus.serial, *shape);
                    return;
                }
                // No cursor-shape-v1: the cursor theme's image, or our arrow (#76).
                let mut themed = self.themed.borrow_mut();
                let themed = themed
                    .get_or_insert_with(|| cursor::Themed::load(&self.conn, self.wl_shm.clone()));
                let hotspot = themed
                    .as_mut()
                    .and_then(|t| t.show(*shape, &self.cursor_surface))
                    .or_else(|| {
                        let (picture, hotspot) = cursor::arrow(cursor::THEME_SIZE);
                        let mut pool = self.pictures.borrow_mut();
                        let pool = pool.as_mut()?;
                        picture.paint(&self.cursor_surface, pool).then_some(hotspot)
                    });
                if let Some((x, y)) = hotspot {
                    pointer.set_cursor(focus.serial, Some(&self.cursor_surface), x, y);
                }
            }
            Cursor::Image(picture, (x, y)) => {
                let mut pool = self.pictures.borrow_mut();
                if let Some(pool) = pool.as_mut()
                    && picture.paint(&self.cursor_surface, pool)
                {
                    pointer.set_cursor(focus.serial, Some(&self.cursor_surface), *x, *y);
                }
            }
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
    /// Touch points down: the window each went down on, and where it last was.
    touches: Vec<(i32, Weak<WlWindow>, (f64, f64))>,
    touch: Option<WlTouch>,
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
        if let Some(adapter) = self.shared.next_adapter.borrow_mut().take() {
            return Ok(adapter);
        }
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
            // Nothing more is drawn while the compositor has yet to read what there is.
            let drawn = send(&self.conn).and_then(|sent| {
                let animating = sent && app.draw();
                Ok((animating, sent && send(&self.conn)?))
            });
            let (animating, sent) = match drawn {
                Ok(d) => d,
                Err(e) => break Err(PlatformError::Other(format!("wayland: {e}"))),
            };
            if app.quit {
                break Ok(());
            }
            let next_timer = slint::platform::duration_until_next_timer_update();
            let wait = if animating || !sent {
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
        // What does not go now goes with the loop's next turn.
        if let Err(e) = send(&self.conn) {
            warn!(%e, "copy");
        }
    }

    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        self.shared.clipboard.borrow().text(&self.conn, &clipboard)
    }
}

/// Send the compositor what was asked of it. `false` where it is too busy to read all of it: the rest
/// is kept, and goes with a later call.
pub fn send(conn: &Connection) -> Result<bool, WaylandError> {
    match conn.flush() {
        Ok(()) => Ok(true),
        Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(false),
        Err(e) => Err(e),
    }
}

/// How long the loop waits between frames while something animates.
const FRAME: Duration = Duration::from_millis(16);

/// Connect to the compositor named by the environment (`WAYLAND_DISPLAY`) and install the
/// platform (see [`install`]). `app_id` is the windows' xdg-shell app id.
///
/// A program started with an activation token (`XDG_ACTIVATION_TOKEN`) uses it for its first
/// window, which then takes focus (COMP-005).
pub fn install_from_env(app_id: &str) -> Result<QuitHandle, Error> {
    let token = std::env::var(ACTIVATION_TOKEN_ENV).ok();
    install_activated(Connection::connect_to_env()?, app_id, token)
}

/// Where a program finds the activation token it was started with.
pub const ACTIVATION_TOKEN_ENV: &str = "XDG_ACTIVATION_TOKEN";

/// Install the platform, with windows on `conn`'s compositor. Once per process; the calling thread
/// runs Slint.
pub fn install(conn: Connection, app_id: &str) -> Result<QuitHandle, Error> {
    install_activated(conn, app_id, None)
}

/// As [`install`], with an activation token for the first window.
pub fn install_activated(
    conn: Connection,
    app_id: &str,
    token: Option<String>,
) -> Result<QuitHandle, Error> {
    let (globals, queue) = registry_queue_init::<App>(&conn).map_err(wayland)?;
    let qh = queue.handle();
    let compositor =
        CompositorState::bind(&globals, &qh).map_err(|_| Error::Missing("wl_compositor"))?;
    let xdg_shell = XdgShell::bind(&globals, &qh).map_err(|_| Error::Missing("xdg_wm_base"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|_| Error::Missing("wl_shm"))?;
    let cursor_shape = CursorShapeManager::bind(&globals, &qh).ok();
    let subcompositor = SubcompositorState::bind(compositor.wl_compositor().clone(), &globals, &qh)
        .ok()
        .map(Arc::new);
    let fractional_scale = globals.bind(&qh, 1..=1, ()).ok();
    let viewporter = globals.bind(&qh, 1..=1, ()).ok();
    let activation: Option<XdgActivationV1> = globals.bind(&qh, 1..=1, ()).ok();
    let pictures = SlotPool::new(64 * 64 * 4, &shm).ok();
    let cursor_surface = compositor.create_surface(&qh);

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
        subcompositor,
        fractional_scale,
        viewporter,
        pictures: RefCell::new(pictures),
        cursor_surface,
        wl_shm: shm.wl_shm().clone(),
        themed: RefCell::new(None),
        conn: conn.clone(),
        drags: RefCell::new(dnd::Drags::default()),
        next_adapter: RefCell::new(None),
        activation: RefCell::new(activation.zip(token)),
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
        touches: Vec::new(),
        touch: None,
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
            w.set_integer_scale(u32::try_from(factor).unwrap_or(1));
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
            w.configure(&configure, &self.shm);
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
        if capability == Capability::Touch && self.touch.is_none() {
            match self.seat_state.get_touch(qh, &seat) {
                Ok(touch) => self.touch = Some(touch),
                Err(e) => warn!(%e, "no touch"),
            }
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
                    focus.seat = Some(seat.clone());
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
                focus.frame = None;
            }
            Capability::Touch => {
                self.touches.clear();
                if let Some(t) = self.touch.take() {
                    t.release();
                }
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
                self.frame_pointer(e);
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
                    drop(focus);
                    self.shared.show_cursor(&window.cursor());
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

impl App {
    /// A pointer event on a surface that is not a window's own: one of a window frame's.
    fn frame_pointer(&mut self, e: &PointerEvent) {
        let on_frame = self
            .shared
            .pointer
            .borrow()
            .frame
            .as_ref()
            .and_then(Weak::upgrade);
        match e.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if let PointerEventKind::Enter { serial } = e.kind {
                    let mut focus = self.shared.pointer.borrow_mut();
                    focus.surface = Some(e.surface.clone());
                    focus.serial = serial;
                }
                let found = self.shared.windows().into_iter().find_map(|w| {
                    w.frame_pointer(&e.surface, e.position)
                        .map(|icon| (w, icon))
                });
                debug!(at = ?e.position, icon = ?found.as_ref().map(|f| f.1), "pointer over a frame");
                if let Some((w, icon)) = found {
                    self.shared.pointer.borrow_mut().frame = Some(Rc::downgrade(&w));
                    self.shared
                        .show_cursor(&Cursor::Shape(cursor::icon_shape(icon)));
                }
            }
            PointerEventKind::Leave { .. } => {
                if let Some(w) = on_frame {
                    w.frame_left();
                }
                let mut focus = self.shared.pointer.borrow_mut();
                focus.frame = None;
                focus.surface = None;
            }
            PointerEventKind::Press { button, serial, .. }
            | PointerEventKind::Release { button, serial, .. } => {
                let pressed = matches!(e.kind, PointerEventKind::Press { .. });
                if pressed {
                    self.shared.clipboard.borrow_mut().input(serial);
                }
                let seat = self.shared.pointer.borrow().seat.clone();
                debug!(
                    button,
                    pressed,
                    frame = on_frame.is_some(),
                    seat = seat.is_some(),
                    "a click on a frame"
                );
                if let (Some(w), Some(seat)) = (on_frame, seat) {
                    w.frame_click(button, pressed, &seat, serial);
                }
            }
            PointerEventKind::Axis { .. } => {}
        }
    }

    /// The window a touch point went down on.
    fn touched(&self, id: i32) -> Option<(Rc<WlWindow>, (f64, f64))> {
        self.touches
            .iter()
            .find(|(i, _, _)| *i == id)
            .and_then(|(_, w, at)| w.upgrade().map(|w| (w, *at)))
    }

    fn touch_event(window: &WlWindow, id: i32, at: (f64, f64), phase: TouchPhase) {
        window.dispatch(WindowEvent::internal(InternalEvent::Touch {
            id,
            position: LogicalPoint::new(at.0 as f32, at.1 as f32),
            phase,
            event_time: None,
            history: TouchHistory::default(),
        }));
    }
}

impl TouchHandler for App {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlTouch,
        serial: u32,
        _: u32,
        surface: WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        self.shared.clipboard.borrow_mut().input(serial);
        let Some(window) = self.shared.window_for(&surface) else {
            return;
        };
        self.touches.retain(|(i, _, _)| *i != id);
        self.touches.push((id, Rc::downgrade(&window), position));
        Self::touch_event(&window, id, position, TouchPhase::Started);
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: u32, _: u32, id: i32) {
        if let Some((window, at)) = self.touched(id) {
            Self::touch_event(&window, id, at, TouchPhase::Ended);
        }
        self.touches.retain(|(i, _, _)| *i != id);
    }

    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlTouch,
        _: u32,
        id: i32,
        position: (f64, f64),
    ) {
        if let Some((window, _)) = self.touched(id) {
            if let Some(t) = self.touches.iter_mut().find(|(i, _, _)| *i == id) {
                t.2 = position;
            }
            Self::touch_event(&window, id, position, TouchPhase::Moved);
        }
    }

    fn shape(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlTouch,
        _: i32,
        _: f64,
        _: f64,
    ) {
    }

    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: i32, _: f64) {}

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch) {
        for (id, window, at) in std::mem::take(&mut self.touches) {
            if let Some(window) = window.upgrade() {
                Self::touch_event(&window, id, at, TouchPhase::Cancelled);
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u64> for App {
    fn event(
        app: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(w) = app.shared.window_by_id(*id)
        {
            w.set_scale(scale as f32 / 120.0);
        }
    }
}

wayland_client::delegate_noop!(App: WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(App: WpViewporter);
wayland_client::delegate_noop!(App: XdgActivationV1);
wayland_client::delegate_noop!(App: WpViewport);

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
                match Keyboard::from_file(&fd.into(), size) {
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
delegate_subcompositor!(App);
delegate_touch!(App);
delegate_data_device!(App);
delegate_primary_selection!(App);

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    struct Nothing;
    wayland_client::delegate_noop!(Nothing: ignore wayland_client::protocol::wl_callback::WlCallback);

    #[test]
    fn a_busy_compositor_ends_no_program() {
        use std::io::Read as _;

        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        theirs.set_nonblocking(true).unwrap();
        let conn = Connection::from_socket(ours).unwrap();
        let queue = conn.new_event_queue::<Nothing>();
        // Requests nobody reads, until no more fit.
        let mut asked = 0;
        while send(&conn).unwrap() {
            let _ = conn.display().sync(&queue.handle(), ());
            asked += 1;
            assert!(asked < 10_000_000, "the socket takes everything");
        }
        assert!(!send(&conn).unwrap(), "still full");
        // Each request is three words.
        let (mut read, mut buf) = (0, [0; 65536]);
        while read < asked * 12 {
            match theirs.read(&mut buf) {
                Ok(n) => read += n,
                Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
            }
            send(&conn).unwrap();
        }
        assert_eq!(read, asked * 12, "nothing is lost");
        assert!(send(&conn).unwrap(), "all of it went");
    }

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
