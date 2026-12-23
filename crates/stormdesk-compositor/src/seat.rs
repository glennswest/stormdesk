//! The seat without libseat or logind (ADR-0012, COMP-021): the virtual terminal the compositor
//! was started on, whose switches it agrees to, and devices opened as files.
//!
//! The compositor opens the devices with its own rights: its user is in the groups that own them
//! (`video`, `input`) or it is started with them. Switching away, the display devices are let go
//! and the input devices closed before the kernel is told it may switch.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::Rc;

use rustix::fs::OFlags;
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM, SIGUSR1, SIGUSR2};
use smithay::backend::session::{AsErrno, Session};
use tracing::{debug, info, warn};

use crate::backend::ioctl::vt::{self, Answer, Shows, Switching};

/// Why there is no seat.
#[derive(Debug, thiserror::Error)]
pub enum SeatError {
    #[error(
        "this is not a virtual terminal (start it on one, or name one the user may open in XDG_VTNR)"
    )]
    NoTerminal,
    #[error("virtual terminal {0}: {1}")]
    Terminal(i32, std::io::Error),
    #[error("signals: {0}")]
    Signals(std::io::Error),
}

/// Why the seat did not do something.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct DeviceError(#[from] std::io::Error);

impl AsErrno for DeviceError {
    fn as_errno(&self) -> Option<i32> {
        self.0.raw_os_error()
    }
}

/// What happened to the seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatEvent {
    /// Another terminal is to be shown: let go of the devices, then call [`Seat::left`].
    Leave,
    /// The compositor's terminal is shown again.
    Taken,
    /// The compositor was asked to end.
    End,
}

/// The virtual terminal the compositor is on.
#[derive(Debug)]
struct Terminal {
    number: i32,
    file: std::fs::File,
    /// The keyboard mode it had.
    keyboard: Option<i32>,
}

impl Terminal {
    /// The process's own terminal, else the one `XDG_VTNR` names.
    fn open() -> Result<Self, SeatError> {
        let own = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| terminal_of(&s));
        let named = || {
            std::env::var("XDG_VTNR")
                .ok()
                .and_then(|v| v.parse::<i32>().ok())
                .filter(|n| (1..64).contains(n))
        };
        let (number, path) = match own {
            // Anyone may open their own terminal by this name, whoever owns the device.
            Some(n) => (n, "/dev/tty".to_owned()),
            None => {
                let n = named().ok_or(SeatError::NoTerminal)?;
                (n, format!("/dev/tty{n}"))
            }
        };
        let failed = |e| SeatError::Terminal(number, e);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags((OFlags::NOCTTY | OFlags::CLOEXEC).bits() as i32)
            .open(path)
            .map_err(failed)?;
        let mut terminal = Self {
            number,
            file,
            keyboard: None,
        };
        // From here on, dropping it puts it back.
        terminal.keyboard = Some(vt::keyboard_mode(&terminal.file).map_err(failed)?);
        vt::set_switching(
            &terminal.file,
            Switching::Signals {
                release: SIGUSR1,
                acquire: SIGUSR2,
            },
        )
        .map_err(failed)?;
        // Its keys are the compositor's, not a shell's under it.
        vt::set_keyboard_mode(&terminal.file, vt::KEYBOARD_OFF).map_err(failed)?;
        vt::show(&terminal.file, Shows::Graphics).map_err(failed)?;
        Ok(terminal)
    }

    fn shown(&self) -> bool {
        vt::active(&self.file).is_ok_and(|n| n == self.number)
    }
}

impl Drop for Terminal {
    /// Leave it as a text terminal the kernel switches by itself.
    fn drop(&mut self) {
        let Some(keyboard) = self.keyboard else {
            return;
        };
        let results = [
            vt::set_keyboard_mode(&self.file, keyboard),
            vt::show(&self.file, Shows::Text),
            vt::set_switching(&self.file, Switching::Kernel),
        ];
        for e in results.into_iter().filter_map(Result::err) {
            warn!(%e, "giving the virtual terminal back");
        }
    }
}

/// The virtual terminal in a process's `/proc/…/stat`: its controlling terminal's device number,
/// the fifth field after the program's name, is 4:1 to 4:63 for one.
fn terminal_of(stat: &str) -> Option<i32> {
    // The name is in brackets and may hold any character, brackets too.
    let (_, rest) = stat.rsplit_once(')')?;
    let device: i32 = rest.split_whitespace().nth(4)?.parse().ok()?;
    let (major, minor) = (device >> 8, device & 0xff);
    (major == 4 && (1..64).contains(&minor)).then_some(minor)
}

/// The seat. Clones are the same seat; the terminal is given back when the last is dropped.
#[derive(Debug, Clone)]
pub struct Seat {
    /// `None` on a machine without virtual terminals, where the seat is always ours.
    terminal: Option<Rc<Terminal>>,
    active: Rc<Cell<bool>>,
}

/// Where the seat's events come from: watch its [`SeatSignals::streams`] and read each with
/// [`SeatSignals::read`].
#[derive(Debug)]
pub struct SeatSignals(Vec<(UnixStream, SeatEvent)>);

impl Seat {
    /// Take the virtual terminal this process is on.
    pub fn take() -> Result<(Self, SeatSignals), SeatError> {
        // Before the terminal may send them: they end a process that does not expect them.
        let signals = SeatSignals::register().map_err(SeatError::Signals)?;
        let terminal = if Path::new("/dev/tty0").exists() {
            Some(Rc::new(Terminal::open()?))
        } else {
            info!("no virtual terminals here: the displays are ours alone");
            None
        };
        let active = terminal.as_ref().is_none_or(|t| t.shown());
        Ok((
            Self {
                terminal,
                active: Rc::new(Cell::new(active)),
            },
            signals,
        ))
    }

    /// The devices were let go after [`SeatEvent::Leave`]: the other terminal may be shown.
    pub fn left(&self) {
        self.active.set(false);
        self.answer(Answer::Leave);
    }

    /// Take the terminal after [`SeatEvent::Taken`]. `false` where it was left again meanwhile.
    pub fn taken(&self) -> bool {
        let shown = self.terminal.as_ref().is_none_or(|t| t.shown());
        if shown {
            self.answer(Answer::Taken);
            self.active.set(true);
        }
        shown
    }

    fn answer(&self, answer: Answer) {
        if let Some(t) = &self.terminal
            && let Err(e) = vt::answer(&t.file, answer)
        {
            debug!(?answer, %e, "answering a terminal switch");
        }
    }
}

impl Session for Seat {
    type Error = DeviceError;

    fn open(&mut self, path: &Path, flags: OFlags) -> Result<OwnedFd, DeviceError> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(flags.contains(OFlags::RDWR))
            .custom_flags((flags - OFlags::RWMODE).bits() as i32)
            .open(path)?;
        Ok(file.into())
    }

    fn close(&mut self, fd: OwnedFd) -> Result<(), DeviceError> {
        drop(fd);
        Ok(())
    }

    fn change_vt(&mut self, vt: i32) -> Result<(), DeviceError> {
        match &self.terminal {
            Some(t) if t.number == vt => Ok(()),
            Some(t) => Ok(vt::activate(&t.file, vt)?),
            None => Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into()),
        }
    }

    fn is_active(&self) -> bool {
        self.active.get()
    }

    fn seat(&self) -> String {
        "seat0".into()
    }
}

impl SeatSignals {
    fn register() -> std::io::Result<Self> {
        let mut signals = Vec::new();
        for (signal, event) in [
            (SIGUSR1, SeatEvent::Leave),
            (SIGUSR2, SeatEvent::Taken),
            // The terminal is given back on the way out.
            (SIGTERM, SeatEvent::End),
            (SIGINT, SeatEvent::End),
            (SIGHUP, SeatEvent::End),
        ] {
            let (ours, handlers) = UnixStream::pair()?;
            ours.set_nonblocking(true)?;
            signal_hook::low_level::pipe::register(signal, handlers)?;
            signals.push((ours, event));
        }
        Ok(Self(signals))
    }

    /// Each stream is readable once its event happened.
    pub fn streams(self) -> impl Iterator<Item = (UnixStream, SeatEvent)> {
        self.0.into_iter()
    }

    /// Take what a readable stream holds. Whether its event happened.
    pub fn read(mut stream: &UnixStream) -> bool {
        let mut buf = [0; 64];
        let mut any = false;
        while let Ok(n @ 1..) = stream.read(&mut buf) {
            any |= n > 0;
        }
        any
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn a_process_knows_its_virtual_terminal() {
        let stat = |tty: i32| format!("42 (a) b (c)) S 1 42 42 {tty} 42 4194304 0 0");
        assert_eq!(terminal_of(&stat(4 << 8 | 1)), Some(1));
        assert_eq!(terminal_of(&stat(4 << 8 | 12)), Some(12));
        assert_eq!(terminal_of(&stat(0)), None, "none");
        assert_eq!(terminal_of(&stat(136 << 8 | 1)), None, "a pseudo-terminal");
        assert_eq!(terminal_of(&stat(4 << 8 | 64)), None, "a serial line");
        assert_eq!(terminal_of("nonsense"), None);
    }

    #[test]
    fn signals_arrive_as_events() {
        let signals = SeatSignals::register().unwrap();
        signal_hook::low_level::raise(SIGUSR1).unwrap();
        let happened: Vec<SeatEvent> = signals
            .streams()
            .filter(|(s, _)| SeatSignals::read(s))
            .map(|(_, e)| e)
            .collect();
        assert_eq!(happened, [SeatEvent::Leave]);
    }

    #[test]
    fn devices_are_opened_as_asked() {
        let mut seat = Seat {
            terminal: None,
            active: Rc::new(Cell::new(true)),
        };
        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let fd = seat.open(Path::new("/dev/null"), flags).unwrap();
        seat.close(fd).unwrap();
        let missing = seat.open(Path::new("/dev/no-such-device"), flags);
        assert_eq!(missing.unwrap_err().as_errno(), Some(2));
        assert!(seat.change_vt(2).is_err(), "there are no terminals");
        assert!(seat.is_active());
    }
}
