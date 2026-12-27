//! The greeter's two connections: to the login daemon, and to the compositor it is the shell of.

use std::cell::RefCell;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc;

use anyhow::{Context as _, Result, bail};
use stormdesk_proto::PROTO_VERSION;
use stormdesk_proto::ipc::{CompositorToShell, ShellToCompositor, read_frame, write_frame};
use stormdesk_proto::login::{GreeterRequest, LoginReply, Person};
use tracing::warn;

/// The machine, as the daemon tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    pub host: String,
    pub people: Vec<Person>,
}

/// The connection to `stormdesk-login`.
#[derive(Debug)]
pub struct Login(UnixStream);

impl Login {
    pub fn connect(path: &Path) -> Result<(Self, Welcome)> {
        let stream = UnixStream::connect(path)
            .with_context(|| format!("connecting to {}", path.display()))?;
        let mut login = Self(stream);
        let hello = GreeterRequest::Hello {
            proto_version: PROTO_VERSION,
        };
        match login.ask(&hello)? {
            LoginReply::Welcome {
                proto_version: PROTO_VERSION,
                host,
                people,
            } => Ok((login, Welcome { host, people })),
            other => bail!("the login daemon answered {other:?}"),
        }
    }

    pub fn ask(&mut self, request: &GreeterRequest) -> Result<LoginReply> {
        write_frame(&mut self.0, request)?;
        Ok(read_frame(&mut self.0)?)
    }

    /// Ask on a thread of its own, one request after the other: checking a password takes a
    /// while. Each answer goes to `answer`; the thread ends with the sender or the connection.
    pub fn in_background(
        mut self,
        answer: impl Fn(LoginReply) + Send + 'static,
    ) -> io::Result<mpsc::Sender<GreeterRequest>> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("login".into())
            .spawn(move || {
                for request in rx {
                    let reply = self.ask(&request).unwrap_or_else(|e| {
                        warn!("the login daemon: {e:#}");
                        LoginReply::Failed {
                            message: "The login service does not answer.".into(),
                        }
                    });
                    answer(reply);
                }
            })?;
        Ok(tx)
    }
}

/// The connection to the compositor (ADR-0006).
#[derive(Debug)]
pub struct Compositor(UnixStream);

impl Compositor {
    /// Connect, and get the activation token that gives the greeter's window the keyboard.
    pub fn connect(path: &Path) -> Result<(Self, String)> {
        let mut stream = UnixStream::connect(path)
            .with_context(|| format!("connecting to {}", path.display()))?;
        let hello = ShellToCompositor::Hello {
            proto_version: PROTO_VERSION,
        };
        write_frame(&mut stream, &hello)?;
        match read_frame(&mut stream)? {
            CompositorToShell::Welcome {
                proto_version: PROTO_VERSION,
            } => {}
            other => bail!("the compositor answered {other:?}"),
        }
        write_frame(&mut stream, &ShellToCompositor::RequestLaunchToken)?;
        let token = loop {
            if let CompositorToShell::LaunchToken { token } = read_frame(&mut stream)? {
                break token;
            }
        };
        // The window list's feed goes on; it is of no use here, but has to be read.
        let mut feed = stream.try_clone()?;
        std::thread::Builder::new()
            .name("compositor-feed".into())
            .spawn(move || while read_frame::<_, CompositorToShell>(&mut feed).is_ok() {})?;
        Ok((Self(stream), token))
    }

    /// BOOT-001: show another tab.
    fn switch_to(&mut self, terminal: u8) {
        let request = ShellToCompositor::SwitchTerminal { terminal };
        if let Err(e) = write_frame(&mut self.0, &request) {
            warn!(%e, "going to another tab");
        }
    }

    /// COMP-024: the background is dark, as the greeter is.
    pub fn set_dark(&mut self) {
        let request = ShellToCompositor::SetColorScheme { dark: true };
        if let Err(e) = write_frame(&mut self.0, &request) {
            warn!(%e, "the colour scheme");
        }
    }

    /// LOGIN-011.
    pub fn set_layout(&mut self, layout: &str) {
        let request = ShellToCompositor::SetKeyboardLayout {
            layout: layout.into(),
        };
        if let Err(e) = write_frame(&mut self.0, &request) {
            warn!(%e, "the keyboard layout");
        }
    }
}

/// The way to the compositor for all of a window's parts, where there is one.
#[derive(Debug, Clone)]
pub struct Terminals(Rc<RefCell<Option<Compositor>>>);

impl Terminals {
    pub fn new(compositor: Option<Compositor>) -> Self {
        Self(Rc::new(RefCell::new(compositor)))
    }

    pub fn go(&self, tab: i32) {
        self.with(|c| {
            if let Ok(tab) = u8::try_from(tab) {
                c.switch_to(tab);
            }
        });
    }

    pub fn with(&self, f: impl FnOnce(&mut Compositor)) {
        if let Some(c) = self.0.borrow_mut().as_mut() {
            f(c);
        }
    }
}
