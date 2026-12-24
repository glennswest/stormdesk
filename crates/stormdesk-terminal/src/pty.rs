//! TERM-001: a program on a pseudo-terminal of its own.
//!
//! The program has to start as the leader of a session whose terminal is the new one, which takes
//! steps between fork and exec. So this program is started again with [`CHILD`] as its first
//! argument: it takes those steps on itself ([`become_program`]) and then becomes the program.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use rustix::pty::OpenptFlags;
use rustix::termios::Winsize;

/// The first argument of the second start.
pub const CHILD: &str = "--become";

/// Output waiting to be shown; the program waits while there is this much.
const BACKLOG: usize = 1 << 20;

/// What runs in the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub command: Vec<OsString>,
    /// A login shell gets a name that starts with `-`.
    pub login: bool,
}

impl Program {
    /// The user's shell: `$SHELL`, else the account's in `passwd`, else `/bin/sh`.
    pub fn shell(env: Option<OsString>, passwd: &str, uid: u32) -> Self {
        let account = passwd.lines().find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() == 7 && f[2].parse() == Ok(uid) && !f[6].is_empty()).then(|| f[6].into())
        });
        Self {
            command: vec![
                env.filter(|s| !s.is_empty())
                    .or(account)
                    .unwrap_or_else(|| "/bin/sh".into()),
            ],
            login: true,
        }
    }

    /// Its name, for the title.
    pub fn name(&self) -> String {
        self.command
            .first()
            .and_then(|c| Path::new(c).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// In the second start: take the terminal on standard input as this session's own and become the
/// program in `args`. Returns only what went wrong.
pub fn become_program(args: impl IntoIterator<Item = OsString>) -> io::Error {
    let mut args = args.into_iter();
    let login = args.next().is_some_and(|a| a == "login");
    let Some(program) = args.next() else {
        return io::Error::new(io::ErrorKind::InvalidInput, "no program");
    };
    if let Err(e) = rustix::process::setsid() {
        return e.into();
    }
    if let Err(e) = rustix::process::ioctl_tiocsctty(io::stdin()) {
        return e.into();
    }
    let mut command = Command::new(&program);
    command.args(args);
    if login {
        let name = Path::new(&program).file_name().unwrap_or(&program);
        let mut arg0 = OsString::from("-");
        arg0.push(name);
        command.arg0(arg0);
    }
    command.exec()
}

#[derive(Debug, Default)]
struct Output {
    bytes: VecDeque<u8>,
    ended: bool,
}

/// A running program and its terminal.
#[derive(Debug)]
pub struct Pty {
    master: File,
    child: Child,
    output: Arc<(Mutex<Output>, Condvar)>,
    input: mpsc::Sender<Vec<u8>>,
}

fn winsize(cols: usize, rows: usize) -> Winsize {
    let short = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    Winsize {
        ws_row: short(rows),
        ws_col: short(cols),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Pty {
    /// Start `program` on a new terminal of `cols` × `rows`, through `this`, the terminal's own
    /// executable. `notify` is called, on another thread, when there is output or it ended.
    pub fn start(
        this: &Path,
        program: &Program,
        home: Option<PathBuf>,
        (cols, rows): (usize, usize),
        notify: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        let master = rustix::pty::openpt(flags)?;
        rustix::pty::grantpt(&master)?;
        rustix::pty::unlockpt(&master)?;
        rustix::termios::tcsetwinsize(&master, winsize(cols, rows))?;
        let name = rustix::pty::ptsname(&master, Vec::new())?;
        let slave = File::from(rustix::fs::open(
            &name,
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?);
        let mut command = Command::new(this);
        command
            .arg(CHILD)
            .arg(if program.login { "login" } else { "plain" })
            .args(&program.command)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env_remove("COLUMNS")
            // The terminal's own; it has been used.
            .env_remove(stormdesk_platform::ACTIVATION_TOKEN_ENV)
            .env_remove("LINES")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        if let Some(home) = home.filter(|h| h.is_dir()) {
            command.current_dir(home);
        }
        let child = command.spawn()?;
        // The command holds this side's copies of the program's end: while they are open, the
        // terminal never ends.
        drop(command);

        let master = File::from(master);
        let output = Arc::new((Mutex::new(Output::default()), Condvar::new()));
        let (mut from, shared) = (master.try_clone()?, Arc::clone(&output));
        std::thread::Builder::new()
            .name("terminal-output".into())
            .spawn(move || {
                let mut buf = [0; 16 * 1024];
                loop {
                    // An error (EIO) is how the end of a terminal reads.
                    let n = match from.read(&mut buf) {
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Ok(n) => n,
                        Err(_) => 0,
                    };
                    let (lock, room) = &*shared;
                    let mut out = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    while out.bytes.len() > BACKLOG {
                        out = room.wait(out).unwrap_or_else(PoisonError::into_inner);
                    }
                    let first = out.bytes.is_empty();
                    out.bytes.extend(&buf[..n]);
                    out.ended = n == 0;
                    drop(out);
                    if first || n == 0 {
                        notify();
                    }
                    if n == 0 {
                        return;
                    }
                }
            })?;
        // Writing waits while the program does not read, so not on the window's thread.
        let (input, waiting) = mpsc::channel::<Vec<u8>>();
        let mut to = master.try_clone()?;
        std::thread::Builder::new()
            .name("terminal-input".into())
            .spawn(move || {
                for bytes in waiting {
                    if to.write_all(&bytes).is_err() {
                        return;
                    }
                }
            })?;
        Ok(Self {
            master,
            child,
            output,
            input,
        })
    }

    /// Type at the program.
    pub fn send(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            // An error means the program is gone.
            let _ = self.input.send(bytes);
        }
    }

    /// The output since the last call, and whether that was all there will be.
    pub fn take_output(&self) -> (Vec<u8>, bool) {
        let (lock, room) = &*self.output;
        let mut out = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = std::mem::take(&mut out.bytes).into();
        room.notify_all();
        (bytes, out.ended)
    }

    /// TERM-006: tell the program the window's new size.
    pub fn resize(&self, cols: usize, rows: usize) -> io::Result<()> {
        Ok(rustix::termios::tcsetwinsize(
            &self.master,
            winsize(cols, rows),
        )?)
    }
}

impl Drop for Pty {
    /// The window closed: the program is told as when a line is hung up.
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None))
            && let Some(group) = i32::try_from(self.child.id())
                .ok()
                .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::HUP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn term_001_the_users_shell() {
        let passwd = "root:x:0:0:root:/root:/bin/rootsh\nu:x:1000:1000::/home/u:/usr/bin/ush\n";
        let shell = |env: Option<&str>, uid| {
            Program::shell(env.map(Into::into), passwd, uid).command[0].clone()
        };
        assert_eq!(shell(Some("/bin/zz"), 1000), "/bin/zz");
        assert_eq!(shell(Some(""), 1000), "/usr/bin/ush");
        assert_eq!(shell(None, 0), "/bin/rootsh");
        assert_eq!(shell(None, 7), "/bin/sh");
        assert_eq!(Program::shell(None, passwd, 1000).name(), "ush");
    }
}
