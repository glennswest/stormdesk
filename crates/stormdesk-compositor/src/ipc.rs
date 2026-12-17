//! The private shell↔compositor socket (ADR-0006).
//!
//! The compositor listens on `$XDG_RUNTIME_DIR/stormdesk/compositor.sock` (a directory only its
//! user can enter). A connection is accepted only from a process the compositor launched (the
//! shell it supervises, COMP-009) running as the compositor's own user: the peer's credentials
//! (`SO_PEERCRED`) are checked before a byte is read. The shell then sends
//! `Hello { proto_version }`; the compositor answers `Welcome` with its own version and closes the
//! connection if the versions differ or the first message is something else.
//!
//! After the handshake the shell's requests (the window list's, WLIST) go to the compositor
//! state, and a [`Link`] on the same connection sends the shell the window list's feed whenever
//! it changes.
#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use stormdesk_proto::PROTO_VERSION;
use stormdesk_proto::ipc::{CompositorToShell, ShellToCompositor, take_frame, write_frame};
use tracing::{debug, info, warn};

/// Errors setting up the socket.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("another compositor is serving {0}")]
    InUse(PathBuf),
    #[error("socket {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Who may connect, and who has.
#[derive(Debug)]
pub struct Peers {
    uid: u32,
    launched: HashSet<i32>,
    shells: usize,
}

impl Default for Peers {
    fn default() -> Self {
        Self::new()
    }
}

impl Peers {
    /// Nobody allowed yet; the user is the compositor's own.
    pub fn new() -> Self {
        Self {
            uid: rustix::process::getuid().as_raw(),
            launched: HashSet::new(),
            shells: 0,
        }
    }

    /// Allow process `pid`, which the compositor launched.
    pub fn allow(&mut self, pid: u32) {
        if let Ok(pid) = i32::try_from(pid) {
            self.launched.insert(pid);
        }
    }

    /// `pid` has exited; a new process with the same number is not ours.
    pub fn forget(&mut self, pid: u32) {
        if let Ok(pid) = i32::try_from(pid) {
            self.launched.remove(&pid);
        }
    }

    /// Whether a peer with these credentials may connect.
    pub fn admits(&self, pid: i32, uid: u32) -> bool {
        uid == self.uid && self.launched.contains(&pid)
    }

    /// Connections that have completed the handshake and are still open.
    pub fn shells(&self) -> usize {
        self.shells
    }
}

/// Create the socket's directory (mode 0700), clear a stale socket left by a compositor that is
/// gone, and bind. Refuses a socket another compositor still answers on.
pub fn bind(path: &Path) -> Result<UnixListener, IpcError> {
    let io = |source| IpcError::Io {
        path: path.to_path_buf(),
        source,
    };
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(io)?;
    }
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(IpcError::InUse(path.to_path_buf()));
        }
        std::fs::remove_file(path).map_err(io)?;
    }
    let listener = UnixListener::bind(path).map_err(io)?;
    listener.set_nonblocking(true).map_err(io)?;
    Ok(listener)
}

/// Check a new connection's peer. Returns the peer's pid when it may stay.
pub fn admit(peers: &Peers, stream: &UnixStream) -> Option<i32> {
    match rustix::net::sockopt::socket_peercred(stream) {
        Ok(cred) => {
            let pid = cred.pid.as_raw_pid();
            let uid = cred.uid.as_raw();
            if peers.admits(pid, uid) {
                Some(pid)
            } else {
                warn!(
                    pid,
                    uid, "compositor socket: refused a process it did not launch"
                );
                None
            }
        }
        Err(e) => {
            warn!(%e, "compositor socket: no peer credentials; refused");
            None
        }
    }
}

/// What a connection should do after reading.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Keep,
    Close,
}

/// One admitted connection: bytes not yet framed, and whether it has said Hello.
#[derive(Debug)]
pub struct Connection {
    pid: i32,
    buf: Vec<u8>,
    greeted: bool,
}

impl Connection {
    pub fn new(pid: i32) -> Self {
        Self {
            pid,
            buf: Vec::new(),
            greeted: false,
        }
    }

    /// Whether the shell has completed the handshake.
    pub fn greeted(&self) -> bool {
        self.greeted
    }

    /// The connecting process.
    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// Read what `stream` has, handle every complete message, and reply on `stream`. Requests
    /// that follow the handshake are added to `requests`, for the compositor state.
    pub fn readable(
        &mut self,
        mut stream: &UnixStream,
        peers: &mut Peers,
        requests: &mut Vec<ShellToCompositor>,
    ) -> Next {
        let mut chunk = [0u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return self.close(peers, "the shell closed the connection"),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    warn!(%e, pid = self.pid, "compositor socket: read");
                    return self.close(peers, "read error");
                }
            }
        }
        loop {
            let msg = match take_frame::<ShellToCompositor>(&mut self.buf) {
                Ok(Some(m)) => m,
                Ok(None) => return Next::Keep,
                Err(e) => {
                    warn!(%e, pid = self.pid, "compositor socket: bad frame");
                    return self.close(peers, "bad frame");
                }
            };
            if self.greeted {
                requests.push(msg);
                continue;
            }
            if self.handle(msg, stream, peers) == Next::Close {
                return self.close(peers, "protocol");
            }
        }
    }

    fn handle(
        &mut self,
        msg: ShellToCompositor,
        mut stream: &UnixStream,
        peers: &mut Peers,
    ) -> Next {
        let ShellToCompositor::Hello { proto_version } = msg else {
            warn!(
                pid = self.pid,
                ?msg,
                "compositor socket: first message is not Hello"
            );
            return Next::Close;
        };
        let welcome = CompositorToShell::Welcome {
            proto_version: PROTO_VERSION,
        };
        let sent = write_frame(&mut stream, &welcome)
            .map_err(|e| e.to_string())
            .and_then(|()| stream.flush().map_err(|e| e.to_string()));
        if let Err(e) = sent {
            warn!(%e, pid = self.pid, "compositor socket: sending Welcome");
            return Next::Close;
        }
        if proto_version != PROTO_VERSION {
            warn!(
                pid = self.pid,
                shell = proto_version,
                compositor = PROTO_VERSION,
                "compositor socket: protocol versions differ"
            );
            return Next::Close;
        }
        self.greeted = true;
        peers.shells += 1;
        info!(pid = self.pid, "shell connected to the compositor socket");
        Next::Keep
    }

    fn close(&mut self, peers: &mut Peers, why: &str) -> Next {
        if self.greeted {
            self.greeted = false;
            peers.shells -= 1;
        }
        debug!(pid = self.pid, why, "compositor socket connection closed");
        Next::Close
    }
}

/// The compositor's side of a greeted connection, for what it sends unasked: the window list's
/// feed. Frames the socket does not take at once wait for the next [`Link::send`].
#[derive(Debug)]
pub struct Link {
    pid: i32,
    stream: UnixStream,
    out: Vec<u8>,
    last: Option<CompositorToShell>,
}

impl Link {
    /// `stream` is a handle on the connection of process `pid` (non-blocking, as accepted).
    pub fn new(pid: i32, stream: UnixStream) -> Self {
        Self {
            pid,
            stream,
            out: Vec::new(),
            last: None,
        }
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// Send `msg` unless it is what this link last sent, and write what is waiting. Returns
    /// false once the connection is broken.
    pub fn send(&mut self, msg: &CompositorToShell) -> bool {
        if self.last.as_ref() != Some(msg) {
            if let Err(e) = write_frame(&mut self.out, msg) {
                warn!(%e, pid = self.pid, "compositor socket: framing a message");
                return false;
            }
            self.last = Some(msg.clone());
        }
        while !self.out.is_empty() {
            match self.stream.write(&self.out) {
                Ok(0) => return false,
                Ok(n) => {
                    self.out.drain(..n);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    debug!(%e, pid = self.pid, "compositor socket: write");
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_launched_processes_of_our_user() {
        let mut p = Peers::new();
        let me = std::process::id();
        let pid = i32::try_from(me).unwrap();
        assert!(!p.admits(pid, p.uid));
        p.allow(me);
        assert!(p.admits(pid, p.uid));
        assert!(!p.admits(pid, p.uid.wrapping_add(1)));
        p.forget(me);
        assert!(!p.admits(pid, p.uid));
    }
}
