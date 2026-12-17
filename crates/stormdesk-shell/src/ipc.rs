//! The shell's end of the private compositor socket (ADR-0006).
//!
//! The compositor that launched the shell names its socket in `STORMDESK_COMPOSITOR_SOCKET`;
//! otherwise the default is `$XDG_RUNTIME_DIR/stormdesk/compositor.sock`. [`connect`] says
//! `Hello` and waits for the compositor's `Welcome`. After that the compositor sends the window
//! list's feed ([`CompositorLink::recv`]) and the panel sends its requests ([`Requests`]).

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stormdesk_proto::ipc::{
    CompositorToShell, FrameError, ShellToCompositor, read_frame, write_frame,
};
use stormdesk_proto::{COMPOSITOR_SOCKET_ENV, PROTO_VERSION, compositor_socket};

/// How long the compositor has to answer `Hello`.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors talking to the compositor.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("connecting to {path}: {source}")]
    Connect {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0}")]
    Frame(#[from] FrameError),
    #[error("the compositor answered Hello with {0:?}")]
    NoWelcome(Box<CompositorToShell>),
    #[error("protocol version {compositor} from the compositor; the shell speaks {shell}")]
    Version { shell: u32, compositor: u32 },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Where the compositor's socket is, from the environment.
pub fn socket_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(COMPOSITOR_SOCKET_ENV) {
        return Some(PathBuf::from(p));
    }
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| compositor_socket(Path::new(&d)))
}

/// A connection to the compositor that has completed the handshake.
#[derive(Debug)]
pub struct CompositorLink {
    stream: UnixStream,
}

/// Connect to the socket at `path` and complete the handshake.
pub fn connect(path: &Path) -> Result<CompositorLink, IpcError> {
    let mut stream = UnixStream::connect(path).map_err(|source| IpcError::Connect {
        path: path.to_path_buf(),
        source,
    })?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    write_frame(
        &mut stream,
        &ShellToCompositor::Hello {
            proto_version: PROTO_VERSION,
        },
    )?;
    match read_frame(&mut stream)? {
        CompositorToShell::Welcome { proto_version } if proto_version == PROTO_VERSION => {}
        CompositorToShell::Welcome { proto_version } => {
            return Err(IpcError::Version {
                shell: PROTO_VERSION,
                compositor: proto_version,
            });
        }
        other => return Err(IpcError::NoWelcome(Box::new(other))),
    }
    stream.set_read_timeout(None)?;
    Ok(CompositorLink { stream })
}

impl CompositorLink {
    /// The next message from the compositor; blocks until one arrives or the link closes.
    pub fn recv(&mut self) -> Result<CompositorToShell, IpcError> {
        Ok(read_frame(&mut self.stream)?)
    }

    /// A handle the panel sends its requests on (WLIST), usable from another thread.
    pub fn requests(&self) -> Result<Requests, IpcError> {
        Ok(Requests(Arc::new(Mutex::new(self.stream.try_clone()?))))
    }
}

/// Sends the window list's requests to the compositor.
#[derive(Debug, Clone)]
pub struct Requests(Arc<Mutex<UnixStream>>);

impl Requests {
    /// Requests written to `stream`, an established connection to the compositor.
    pub fn from_stream(stream: UnixStream) -> Self {
        Self(Arc::new(Mutex::new(stream)))
    }

    /// Send `msg`; a link that is gone is logged, as the shell goes on without it.
    pub fn send(&self, msg: &ShellToCompositor) {
        let sent = match self.0.lock() {
            Ok(mut stream) => write_frame(&mut *stream, msg).map_err(|e| e.to_string()),
            Err(_) => Err("the link's lock is poisoned".to_string()),
        };
        if let Err(e) = sent {
            tracing::warn!(%e, ?msg, "request to the compositor not sent");
        }
    }
}
