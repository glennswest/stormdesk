//! A user's session (specs/session.md): what starts, in which order, with which environment, and
//! how it ends.
#![forbid(unsafe_code)]

pub mod autostart;

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tracing::{info, warn};

/// How long a program that was asked to end may take.
const GRACE: Duration = Duration::from_secs(3);
/// How long the message bus may take to listen.
const BUS_WAIT: Duration = Duration::from_secs(5);

/// What the session is made of, by program.
#[derive(Debug, Clone)]
pub struct Programs {
    /// Started when there is no message bus; `None` when it is not installed.
    pub bus: Option<PathBuf>,
    pub settingsd: PathBuf,
    pub compositor: PathBuf,
    pub shell: PathBuf,
    pub notifyd: PathBuf,
    /// The compositor's backend.
    pub backend: String,
}

/// SESS-003.
const ENVIRONMENT: [(&str, &str); 3] = [
    ("XDG_CURRENT_DESKTOP", "stormdesk"),
    ("XDG_SESSION_DESKTOP", "stormdesk"),
    ("XDG_SESSION_TYPE", "wayland"),
];

/// A running session: its programs in the order they started.
#[derive(Debug)]
pub struct Session {
    env: Vec<(OsString, OsString)>,
    running: Vec<(String, Child)>,
    has_bus: bool,
}

impl Session {
    pub fn new() -> Self {
        Self {
            env: ENVIRONMENT
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
            running: Vec::new(),
            has_bus: false,
        }
    }

    fn set(&mut self, key: &str, value: impl Into<OsString>) {
        self.env.push((key.into(), value.into()));
    }

    fn command(&self, program: &OsStr) -> Command {
        let mut c = Command::new(program);
        c.envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null());
        c
    }

    fn start(&mut self, program: &Path, mut command: Command) -> io::Result<()> {
        let name = program
            .file_name()
            .unwrap_or(program.as_os_str())
            .to_string_lossy()
            .into_owned();
        let child = command.spawn()?;
        info!(name, pid = child.id(), "started");
        self.running.push((name, child));
        Ok(())
    }

    /// A program the session goes on without.
    fn start_service(&mut self, program: &Path) {
        let command = self.command(program.as_os_str());
        if let Err(e) = self.start(program, command) {
            warn!(program = %program.display(), %e, "not started");
        }
    }

    /// SESS-002: use the bus at `given`, else start one of our own in `runtime`.
    fn start_bus(&mut self, given: Option<OsString>, runtime: &Path, bus: Option<&Path>) {
        if given.is_some() {
            self.has_bus = true;
            return;
        }
        let socket = runtime.join("bus");
        let mut address = OsString::from("unix:path=");
        address.push(&socket);
        if !socket.exists() {
            let Some(bus) = bus else {
                info!("there is no message bus; going without");
                return;
            };
            let mut command = self.command(bus.as_os_str());
            let mut arg = OsString::from("--address=");
            arg.push(&address);
            command.args(["--session", "--nofork", "--nopidfile"]).arg(arg);
            if let Err(e) = self.start(bus, command) {
                warn!(%e, "no message bus");
                return;
            }
            let end = Instant::now() + BUS_WAIT;
            while !socket.exists() {
                if Instant::now() > end {
                    warn!("the message bus does not listen");
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.set("DBUS_SESSION_BUS_ADDRESS", address);
        self.has_bus = true;
    }

    /// Start the compositor, which starts the shell, and wait until clients can connect.
    /// It gets this process's standard input, which is the display's terminal.
    fn start_compositor(&mut self, p: &Programs) -> io::Result<()> {
        let mut command = self.command(p.compositor.as_os_str());
        command
            .args(["--backend", &p.backend, "--shell"])
            .arg(&p.shell)
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped());
        self.start(&p.compositor, command)?;
        let out = self.running.last_mut().and_then(|(_, c)| c.stdout.take());
        let mut line = String::new();
        if let Some(out) = out {
            BufReader::new(out).read_line(&mut line)?;
        }
        let display = line
            .trim_end()
            .strip_prefix("WAYLAND_DISPLAY=")
            .ok_or_else(|| io::Error::other("the compositor did not start"))?;
        self.set("WAYLAND_DISPLAY", display);
        Ok(())
    }

    /// Run the session until the compositor ends (SESS-002, SESS-004).
    pub fn run(
        &mut self,
        programs: &Programs,
        runtime: &Path,
        given_bus: Option<OsString>,
        autostart: &[Vec<String>],
    ) -> io::Result<()> {
        self.start_bus(given_bus, runtime, programs.bus.as_deref());
        if self.has_bus {
            self.start_service(&programs.settingsd);
        }
        self.start_compositor(programs)?;
        let compositor = self.running.len() - 1;
        if self.has_bus {
            self.share_environment();
            self.start_service(&programs.notifyd);
        }
        for command in autostart {
            if let Some((program, args)) = command.split_first() {
                let mut c = self.command(OsStr::new(program));
                c.args(args);
                if let Err(e) = self.start(Path::new(program), c) {
                    warn!(program, %e, "autostart");
                }
            }
        }
        let status = self.running[compositor].1.wait()?;
        info!(%status, "the compositor ended");
        Ok(())
    }

    /// SESS-003: programs the bus starts get the session's environment too.
    fn share_environment(&mut self) {
        let mut names: Vec<OsString> = self.env.iter().map(|(k, _)| k.clone()).collect();
        names.dedup();
        let mut c = self.command(OsStr::new("dbus-update-activation-environment"));
        match c.args(names).status() {
            Ok(s) if s.success() => {}
            Ok(s) => warn!(%s, "the bus's activation environment"),
            Err(e) => info!(%e, "the bus's activation environment stays as it is"),
        }
    }

    /// SESS-004: end everything still running, the last started first.
    pub fn stop(&mut self) {
        while let Some((name, mut child)) = self.running.pop() {
            info!(name, "stopping");
            if let Err(e) = end(&mut child) {
                warn!(name, %e, "stopping");
            }
        }
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

fn end(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    let pid = i32::try_from(child.id()).map_err(io::Error::other)?;
    kill(Pid::from_raw(pid), Signal::SIGTERM)?;
    let limit = Instant::now() + GRACE;
    while child.try_wait()?.is_none() {
        if Instant::now() > limit {
            child.kill()?;
            child.wait()?;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
