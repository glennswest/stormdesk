//! Headless backend and test harness (COMP-001).
//!
//! Runs the compositor core with one virtual output and no rendering or input devices. Clients
//! connect over a Wayland socket ([`Headless::listen`]) or are handed one end of a socket pair
//! ([`Headless::connect`]); a test then pumps the compositor with [`Headless::run_until`] and
//! inspects what it did through [`Headless::state`].
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::wayland::socket::ListeningSocketSource;
use tracing::warn;

use crate::state::{ClientState, State};

/// Errors setting up or running the headless compositor.
#[derive(Debug, thiserror::Error)]
pub enum HeadlessError {
    #[error("setting up the compositor: {0}")]
    Setup(String),
    #[error("event loop: {0}")]
    EventLoop(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// What the event loop owns: the display and the compositor state, kept apart so the display can
/// dispatch into the state.
pub struct Compositor {
    pub display: Display<State>,
    pub state: State,
}

impl std::fmt::Debug for Compositor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Compositor")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// A headless compositor: one virtual output, Wayland clients, no rendering.
pub struct Headless {
    event_loop: EventLoop<'static, Compositor>,
    comp: Compositor,
}

impl std::fmt::Debug for Headless {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Headless")
            .field("comp", &self.comp)
            .finish_non_exhaustive()
    }
}

/// Size of the virtual output when none is given: 1920×1080 at scale 1.
pub const DEFAULT_SIZE: (i32, i32) = (1920, 1080);

impl Headless {
    /// A compositor with one virtual output of `size` physical pixels at scale 1.
    pub fn new(size: (i32, i32)) -> Result<Self, HeadlessError> {
        let mut display: Display<State> =
            Display::new().map_err(|e| HeadlessError::Setup(e.to_string()))?;
        let state = State::new(&display.handle(), size);
        let event_loop: EventLoop<'static, Compositor> =
            EventLoop::try_new().map_err(|e| HeadlessError::EventLoop(e.to_string()))?;

        let fd = display.backend().poll_fd().try_clone_to_owned()?;
        event_loop
            .handle()
            .insert_source(
                Generic::new(fd, Interest::READ, Mode::Level),
                |_, _, comp| {
                    comp.display.dispatch_clients(&mut comp.state)?;
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;

        Ok(Self {
            event_loop,
            comp: Compositor { display, state },
        })
    }

    /// Listen on a new Wayland socket in `XDG_RUNTIME_DIR` and return its name (the value for
    /// `WAYLAND_DISPLAY`). `name` picks the socket name; `None` takes the first free `wayland-N`.
    pub fn listen(&mut self, name: Option<&str>) -> Result<OsString, HeadlessError> {
        let source = match name {
            Some(n) => ListeningSocketSource::with_name(n),
            None => ListeningSocketSource::new_auto(),
        }
        .map_err(|e| HeadlessError::Setup(e.to_string()))?;
        let socket_name = source.socket_name().to_os_string();
        self.event_loop
            .handle()
            .insert_source(source, |stream, _, comp| {
                let mut dh = comp.display.handle();
                if let Err(e) = dh.insert_client(stream, Arc::new(ClientState::default())) {
                    warn!(%e, "accepting a client");
                }
            })
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;
        Ok(socket_name)
    }

    /// Add a client on a new socket pair and return the client's end, for
    /// `wayland_client::Connection::from_socket`.
    pub fn connect(&mut self) -> Result<UnixStream, HeadlessError> {
        let (server, client) = UnixStream::pair()?;
        self.comp
            .display
            .handle()
            .insert_client(server, Arc::new(ClientState::default()))?;
        Ok(client)
    }

    /// Handle what clients sent, waiting up to `timeout` for something to arrive, then send the
    /// replies.
    pub fn dispatch(&mut self, timeout: Duration) -> Result<(), HeadlessError> {
        self.event_loop
            .dispatch(Some(timeout), &mut self.comp)
            .map_err(|e| HeadlessError::EventLoop(e.to_string()))?;
        self.comp.state.refresh();
        self.comp.display.flush_clients()?;
        Ok(())
    }

    /// Dispatch until `done` holds or `limit` has passed. Returns whether `done` held.
    pub fn run_until(
        &mut self,
        limit: Duration,
        mut done: impl FnMut(&State) -> bool,
    ) -> Result<bool, HeadlessError> {
        let end = Instant::now() + limit;
        loop {
            if done(&self.comp.state) {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= end {
                return Ok(false);
            }
            self.dispatch((end - now).min(Duration::from_millis(20)))?;
        }
    }

    /// Run until the process is killed.
    pub fn run(&mut self) -> Result<(), HeadlessError> {
        loop {
            self.dispatch(Duration::from_secs(1))?;
        }
    }

    pub fn state(&self) -> &State {
        &self.comp.state
    }
}
