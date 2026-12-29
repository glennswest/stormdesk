//! Headless backend and test harness (COMP-001).
//!
//! Runs the compositor core with one virtual output and no rendering or input devices: a test
//! feeds input through [`Headless::state_mut`]. Clients
//! connect over a Wayland socket ([`Headless::listen`]) or are handed one end of a socket pair
//! ([`Headless::connect`]); a test then pumps the compositor with [`Headless::run_until`] and
//! inspects what it did through [`Headless::state`].
//!
//! It also serves the private shell socket ([`Headless::serve_ipc`], ADR-0006) and launches and
//! supervises the shell ([`Headless::launch_shell`], COMP-009).
#![forbid(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{
    EventLoop, EventSource, Interest, Mode, PostAction, RegistrationToken,
};
use smithay::reexports::wayland_server::{Display, DisplayHandle};
pub use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::socket::ListeningSocketSource;
use stormdesk_proto::COMPOSITOR_SOCKET_ENV;
use tracing::{debug, warn};

use crate::arrangement::{ArrangementError, ArrangementFile, ScreensFor};
use crate::ipc::{self, Next, Peers};
use crate::state::{ClientState, State, StateError};
use crate::supervisor::{ShellEvent, ShellSupervisor};

/// How often the display arrangement files are looked at for changes.
pub const ARRANGEMENTS_POLL: Duration = Duration::from_secs(1);

/// The arrangements in the file at `path` (COMP-015). A missing file has none; one that cannot
/// be read or parsed is reported and left out: the desktop starts side by side rather than not
/// at all.
pub fn load_arrangements(path: &Path) -> ArrangementFile {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return ArrangementFile::default(),
        Err(e) => {
            warn!(path = %path.display(), %e, "display arrangements not read");
            return ArrangementFile::default();
        }
    };
    match ArrangementFile::parse(&text) {
        Ok(f) => f,
        Err(e) => {
            warn!(path = %path.display(), %e, "display arrangements not used");
            ArrangementFile::default()
        }
    }
}

/// Save how a set of monitors is used in the user's file at `path` (COMP-027), and leave the rest of it
/// as it is. A file that cannot be parsed is not touched.
fn save_screens(path: &Path, chosen: &ScreensFor) -> Result<(), ArrangementError> {
    let failed = |e: std::io::Error| ArrangementError(e.to_string());
    let mut file = match std::fs::read_to_string(path) {
        Ok(text) => ArrangementFile::parse(&text)?,
        Err(e) if e.kind() == ErrorKind::NotFound => ArrangementFile::default(),
        Err(e) => return Err(failed(e)),
    };
    chosen.clone().save(&mut file.screens);
    let text = file.to_toml()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    // Written whole, then renamed over the old one: nobody reads half a file.
    let new = path.with_extension("toml.screens");
    std::fs::write(&new, text).map_err(failed)?;
    std::fs::rename(&new, path).map_err(failed)
}

/// What tells a file changed: its modification time and length, or nothing for a missing file.
fn file_stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// How often the supervisor checks on the shell.
const SUPERVISE_EVERY: Duration = Duration::from_millis(100);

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
    /// Who may use the private shell socket, and who is connected.
    pub peers: Peers,
    /// Connections accepted on the private socket, waiting to be watched by the event loop.
    accepted: Vec<(i32, UnixStream)>,
    /// Shells that completed the handshake: they get the window list's feed.
    links: Vec<ipc::Link>,
    /// The running shell process, if the compositor launched one.
    shell_pid: Option<u32>,
    /// Something that can show happened since [`Headless::take_changed`] last asked.
    changed: bool,
}

impl Compositor {
    /// Send each linked shell the window list's feed, if it changed since that shell last had it.
    fn feed_shells(&mut self) {
        self.state.check_logout(Instant::now());
        self.changed |= self.state.end_sign(Instant::now());
        let messages = self.state.take_to_shell();
        if self.links.is_empty() {
            return;
        }
        for m in &messages {
            self.links.retain_mut(|l| l.send(m));
        }
        let feed = self.state.shell_windows();
        self.links.retain_mut(|l| l.send(&feed));
    }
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
    ipc_path: Option<PathBuf>,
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
        Self::with_state(|dh| State::new(dh, size))
    }

    /// A compositor with no output yet: a backend with real monitors adds them.
    pub fn without_outputs() -> Result<Self, HeadlessError> {
        Self::with_state(State::without_outputs)
    }

    fn with_state(
        make: impl FnOnce(&DisplayHandle) -> Result<State, StateError>,
    ) -> Result<Self, HeadlessError> {
        let mut display: Display<State> =
            Display::new().map_err(|e| HeadlessError::Setup(e.to_string()))?;
        let state = make(&display.handle()).map_err(|e| HeadlessError::Setup(e.to_string()))?;
        let event_loop: EventLoop<'static, Compositor> =
            EventLoop::try_new().map_err(|e| HeadlessError::EventLoop(e.to_string()))?;

        let fd = display.backend().poll_fd().try_clone_to_owned()?;
        event_loop
            .handle()
            .insert_source(
                Generic::new(fd, Interest::READ, Mode::Level),
                |_, _, comp| {
                    comp.changed = true;
                    comp.display.dispatch_clients(&mut comp.state)?;
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;

        Ok(Self {
            event_loop,
            comp: Compositor {
                display,
                state,
                peers: Peers::new(),
                accepted: Vec::new(),
                links: Vec::new(),
                shell_pid: None,
                changed: true,
            },
            ipc_path: None,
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
                let state = ClientState::for_stream(&stream);
                if let Err(e) = dh.insert_client(stream, Arc::new(state)) {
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
        let state = ClientState::for_stream(&server);
        self.comp
            .display
            .handle()
            .insert_client(server, Arc::new(state))?;
        Ok(client)
    }

    /// Handle what clients sent, waiting up to `timeout` for something to arrive, then send the
    /// replies.
    pub fn dispatch(&mut self, timeout: Duration) -> Result<(), HeadlessError> {
        self.event_loop
            .dispatch(Some(timeout), &mut self.comp)
            .map_err(|e| HeadlessError::EventLoop(e.to_string()))?;
        self.watch_accepted();
        self.comp.state.refresh();
        self.comp.feed_shells();
        self.comp.display.flush_clients()?;
        Ok(())
    }

    /// Send clients what the compositor has for them now: after input fed in from outside the
    /// event loop, so it reaches them before the next dispatch.
    pub fn flush(&mut self) -> Result<(), HeadlessError> {
        self.comp.state.refresh();
        self.comp.feed_shells();
        self.comp.display.flush_clients()?;
        Ok(())
    }

    /// Wake the event loop when `fd` can be read: a backend that reads it itself after each
    /// [`Headless::dispatch`] (the nested backend's connection to its host).
    pub fn wake_on(&mut self, fd: std::os::fd::OwnedFd) -> Result<(), HeadlessError> {
        self.event_loop
            .handle()
            .insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, _, _| {
                Ok(PostAction::Continue)
            })
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;
        Ok(())
    }

    /// Have the event loop watch `source` and call `callback` for its events: a backend's
    /// devices (the DRM/KMS backend, `crate::drm`).
    pub(crate) fn insert_source<S, F>(
        &mut self,
        source: S,
        callback: F,
    ) -> Result<RegistrationToken, HeadlessError>
    where
        S: EventSource + 'static,
        F: FnMut(S::Event, &mut S::Metadata, &mut Compositor) -> S::Ret + 'static,
    {
        self.event_loop
            .handle()
            .insert_source(source, callback)
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))
    }

    /// Stop watching a source.
    pub(crate) fn remove_source(&mut self, token: RegistrationToken) {
        self.event_loop.handle().remove(token);
    }

    /// Whether clients, the shell or the arrangement files did anything since the last call: a
    /// backend that draws has nothing to look at while they did not.
    pub(crate) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.comp.changed)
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

    /// Run until the user has logged out (SESS-004) or the process is killed.
    pub fn run(&mut self) -> Result<(), HeadlessError> {
        while !self.comp.state.logged_out() {
            self.dispatch(Duration::from_secs(1))?;
        }
        Ok(())
    }

    /// The text of the clipboard (or the primary selection) a client holds: asks it, serving it
    /// until it has written all of it or `limit` has passed (#69).
    pub fn selection_text(
        &mut self,
        target: SelectionTarget,
        limit: Duration,
    ) -> Result<Option<String>, HeadlessError> {
        let Some(mut reader) = self.comp.state.request_selection_text(target) else {
            return Ok(None);
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = tx.send(reader.read_to_string(&mut text).map(|_| text));
        });
        let end = Instant::now() + limit;
        loop {
            match rx.try_recv() {
                Ok(read) => return Ok(read.ok()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(None),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            if Instant::now() >= end {
                return Ok(None);
            }
            self.dispatch(Duration::from_millis(10))?;
        }
    }

    pub fn state(&self) -> &State {
        &self.comp.state
    }

    /// The compositor state, to feed it input ([`State::pointer_motion`], [`State::pointer_button`],
    /// [`State::key`]) or act for the window list ([`State::activate`]). What it sends clients
    /// goes out on the next dispatch.
    pub fn state_mut(&mut self) -> &mut State {
        &mut self.comp.state
    }

    /// Serve the private shell socket at `path` (ADR-0006; the default is
    /// [`stormdesk_proto::compositor_socket`]). Only processes allowed with
    /// [`allow_peer`](Self::allow_peer), which [`launch_shell`](Self::launch_shell) does for the
    /// shell, can connect.
    pub fn serve_ipc(&mut self, path: &Path) -> Result<(), HeadlessError> {
        let listener = ipc::bind(path).map_err(|e| HeadlessError::Setup(e.to_string()))?;
        self.event_loop
            .handle()
            .insert_source(
                Generic::new(listener, Interest::READ, Mode::Level),
                move |_, listener, comp| {
                    loop {
                        let stream = match listener.as_ref().accept() {
                            Ok((stream, _)) => stream,
                            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                            Err(e) => {
                                warn!(%e, "compositor socket: accept");
                                break;
                            }
                        };
                        // A refused peer's stream is dropped here, which closes it.
                        let Some(pid) = ipc::admit(&comp.peers, &stream) else {
                            continue;
                        };
                        if let Err(e) = stream.set_nonblocking(true) {
                            warn!(%e, "compositor socket: non-blocking");
                            continue;
                        }
                        // Watched after this dispatch (see `watch_accepted`): a callback that
                        // held the loop's handle would keep the loop alive after it is dropped.
                        comp.accepted.push((pid, stream));
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;
        self.ipc_path = Some(path.to_path_buf());
        Ok(())
    }

    /// Watch the connections the private socket accepted during the last dispatch.
    fn watch_accepted(&mut self) {
        for (pid, stream) in std::mem::take(&mut self.comp.accepted) {
            let mut conn = ipc::Connection::new(pid);
            let source = Generic::new(stream, Interest::READ, Mode::Level);
            let added = self
                .event_loop
                .handle()
                .insert_source(source, move |_, stream, comp| {
                    let mut requests = Vec::new();
                    let next = conn.readable(stream.as_ref(), &mut comp.peers, &mut requests);
                    let pid = conn.pid();
                    if conn.greeted() && !comp.links.iter().any(|l| l.pid() == pid) {
                        match stream.as_ref().try_clone() {
                            Ok(s) => comp.links.push(ipc::Link::new(pid, s)),
                            Err(e) => warn!(%e, "compositor socket: no handle to send on"),
                        }
                    }
                    comp.changed |= !requests.is_empty();
                    for r in &requests {
                        if !comp.state.shell_request(r) {
                            // The switcher's, workspaces' and snapping's requests arrive with
                            // those features (#30 and the workspace and snap issues).
                            warn!(
                                pid,
                                ?r,
                                "compositor socket: request this compositor does not handle"
                            );
                        }
                    }
                    Ok(match next {
                        Next::Keep => PostAction::Continue,
                        Next::Close => {
                            comp.links.retain(|l| l.pid() != pid);
                            PostAction::Remove
                        }
                    })
                });
            if let Err(e) = added {
                let error = e.error;
                warn!(%error, "compositor socket: watching a connection");
            }
        }
    }

    /// Use the user's (`user`) and the administrator's (`admin`) display arrangement files
    /// (COMP-015) now, and again whenever either changes, looking every `every`: the Displays
    /// page saves the user's file when the user keeps an arrangement (SET-006). How the user has the
    /// monitors used with the keyboard is saved there too (COMP-027).
    pub fn watch_arrangements(
        &mut self,
        user: Option<PathBuf>,
        admin: PathBuf,
        every: Duration,
    ) -> Result<(), HeadlessError> {
        let stamp = {
            let (user, admin) = (user.clone(), admin.clone());
            move || (user.as_deref().and_then(file_stamp), file_stamp(&admin))
        };
        if let Some(path) = user.clone() {
            self.comp.state.save_screens_with(Box::new(move |chosen| {
                if let Err(e) = save_screens(&path, chosen) {
                    warn!(path = %path.display(), %e, "how the monitors are used is not saved");
                }
            }));
        }
        let load = move |state: &mut State| {
            let u = user.as_deref().map(load_arrangements).unwrap_or_default();
            let a = load_arrangements(&admin);
            state.set_arrangements(u.arrangement, a.arrangement);
            state.set_saved_screens(u.screens, a.screens);
        };
        let mut last = stamp();
        load(&mut self.comp.state);
        self.event_loop
            .handle()
            .insert_source(Timer::from_duration(every), move |_, _, comp| {
                let now = stamp();
                if now != last {
                    last = now;
                    debug!("display arrangement files changed");
                    load(&mut comp.state);
                    comp.changed = true;
                }
                TimeoutAction::ToDuration(every)
            })
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;
        Ok(())
    }

    /// Stop offering cursor-shape-v1, as a compositor without it would; for clients that must
    /// then draw named cursors themselves (#76). Clients connecting afterwards are not offered it.
    pub fn withdraw_cursor_shape(&mut self) {
        let id = self.comp.state.cursor_shape_state.global();
        self.comp.display.handle().remove_global::<State>(id);
    }

    /// Stop offering xdg-decoration, as a compositor that draws no frames would: windows then
    /// draw their own (COMP-003). Clients connecting afterwards are not offered it.
    pub fn withdraw_server_decorations(&mut self) {
        let id = self.comp.state.xdg_decoration_state.global();
        self.comp.display.handle().remove_global::<State>(id);
    }

    /// Let process `pid` use the private shell socket.
    pub fn allow_peer(&mut self, pid: u32) {
        self.comp.peers.allow(pid);
    }

    /// The process id of the shell [`launch_shell`](Self::launch_shell) started, while it runs.
    pub fn shell_pid(&self) -> Option<u32> {
        self.comp.shell_pid
    }

    /// Shells connected to the private socket that have completed the handshake.
    pub fn shell_links(&self) -> usize {
        self.comp.peers.shells()
    }

    /// Launch `program args…` as the shell and start it again whenever it exits (COMP-009). Its
    /// environment gets `WAYLAND_DISPLAY` (when given) and, if [`serve_ipc`](Self::serve_ipc) was
    /// called first, the private socket's path in [`COMPOSITOR_SOCKET_ENV`]. Each shell process
    /// may use the private socket while it runs.
    pub fn launch_shell(
        &mut self,
        program: impl Into<OsString>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
        wayland_display: Option<&OsStr>,
    ) -> Result<(), HeadlessError> {
        let mut env: Vec<(OsString, OsString)> = Vec::new();
        if let Some(d) = wayland_display {
            env.push(("WAYLAND_DISPLAY".into(), d.to_os_string()));
        }
        if let Some(p) = &self.ipc_path {
            env.push((COMPOSITOR_SOCKET_ENV.into(), p.clone().into_os_string()));
        }
        let mut supervisor = ShellSupervisor::new(program, args, env);
        self.event_loop
            .handle()
            .insert_source(Timer::immediate(), move |_, _, comp| {
                for event in supervisor.poll(Instant::now()) {
                    match event {
                        ShellEvent::Started(pid) => {
                            comp.peers.allow(pid);
                            comp.shell_pid = Some(pid);
                        }
                        ShellEvent::Exited(pid) => {
                            comp.peers.forget(pid);
                            if comp.shell_pid == Some(pid) {
                                comp.shell_pid = None;
                                comp.state.shell_ended();
                            }
                        }
                    }
                }
                TimeoutAction::ToDuration(SUPERVISE_EVERY)
            })
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;
        Ok(())
    }

    /// Launch `program args…` as the seat's input method and start it again whenever it exits,
    /// as the shell is (COMP-009). Only the process it runs as may bind the input method manager
    /// (COMP-017, #75). Its environment gets `WAYLAND_DISPLAY` when given.
    pub fn launch_input_method(
        &mut self,
        program: impl Into<OsString>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
        wayland_display: Option<&OsStr>,
    ) -> Result<(), HeadlessError> {
        let env: Vec<(OsString, OsString)> = wayland_display
            .map(|d| ("WAYLAND_DISPLAY".into(), d.to_os_string()))
            .into_iter()
            .collect();
        let mut supervisor = ShellSupervisor::new(program, args, env);
        self.event_loop
            .handle()
            .insert_source(Timer::immediate(), move |_, _, comp| {
                for event in supervisor.poll(Instant::now()) {
                    match event {
                        ShellEvent::Started(pid) => comp.state.allow_input_method(pid),
                        ShellEvent::Exited(pid) => comp.state.forget_input_method(pid),
                    }
                }
                TimeoutAction::ToDuration(SUPERVISE_EVERY)
            })
            .map_err(|e| HeadlessError::EventLoop(e.error.to_string()))?;
        Ok(())
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        if let Some(p) = &self.ipc_path {
            let _ = std::fs::remove_file(p);
        }
    }
}
