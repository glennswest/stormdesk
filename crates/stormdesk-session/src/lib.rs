//! A user's session (specs/session.md): what starts, in which order, with which environment, and
//! how it ends.
#![forbid(unsafe_code)]

pub mod autostart;
pub mod bus;
pub mod units;

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead as _, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use stormdesk_proto::ipc::After;
use tracing::{info, warn};

use crate::units::Units;

/// How long a program that was asked to end may take.
const GRACE: Duration = Duration::from_secs(3);
/// How long the message bus may take to listen.
const BUS_WAIT: Duration = Duration::from_secs(5);

/// What the session is made of, by program.
#[derive(Debug, Clone)]
pub struct Programs {
    /// Started when there is no message bus (SESS-008); `None` to go without.
    pub bus: Option<PathBuf>,
    pub settingsd: PathBuf,
    pub compositor: PathBuf,
    pub shell: PathBuf,
    pub notifyd: PathBuf,
    /// `systemctl`, when a systemd user manager runs for this user.
    pub systemctl: Option<PathBuf>,
    /// The compositor's backend.
    pub backend: String,
}

/// How often the session looks whether something ended.
const LOOK: Duration = Duration::from_millis(100);
/// A service that ended is started again this often, each time after twice the wait.
const RESTARTS: u32 = 5;
const FIRST_WAIT: Duration = Duration::from_millis(250);

/// A service this session supervises itself.
#[derive(Debug)]
struct Service {
    program: PathBuf,
    restarts: u32,
    /// When to start it again, once it has ended.
    due: Option<Instant>,
}

/// Something running, in the order of starting.
#[derive(Debug)]
struct Running {
    name: String,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Program(Child),
    Supervised(Service, Child),
    /// A unit of the user's systemd.
    Unit(&'static str),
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
    running: Vec<Running>,
    has_bus: bool,
    /// The address of the bus the session was given. It may start services; one that the session
    /// starts itself does not.
    given_bus: Option<String>,
    units: Option<Units>,
    /// Set when the session is asked to end from outside.
    ended: Arc<AtomicBool>,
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
            given_bus: None,
            units: None,
            ended: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Set this to end the session, as when its process is told to (SIGTERM).
    pub fn ended(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ended)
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
        let child = command.spawn()?;
        self.note(program, child.id());
        self.running.push(Running {
            name: name_of(program),
            kind: Kind::Program(child),
        });
        Ok(())
    }

    fn note(&self, program: &Path, pid: u32) {
        info!(program = %program.display(), pid, "started");
    }

    /// Start a service: `unit` of the user's systemd, which then looks after it, else `program`,
    /// which this session looks after. The session goes on without one that does not start.
    fn start_service(&mut self, unit: &'static str, program: &Path) {
        if let Some(units) = &self.units {
            match units.start(unit) {
                Ok(()) => {
                    info!(unit, "started");
                    self.running.push(Running {
                        name: unit.into(),
                        kind: Kind::Unit(unit),
                    });
                    return;
                }
                Err(e) => warn!(unit, %e, "not started; starting the program itself"),
            }
        }
        match self.command(program.as_os_str()).spawn() {
            Ok(child) => {
                self.note(program, child.id());
                let service = Service {
                    program: program.to_owned(),
                    restarts: 0,
                    due: None,
                };
                self.running.push(Running {
                    name: name_of(program),
                    kind: Kind::Supervised(service, child),
                });
            }
            Err(e) => warn!(program = %program.display(), %e, "not started"),
        }
    }

    /// Start services that ended again.
    fn look_after_services(&mut self) -> io::Result<()> {
        let now = Instant::now();
        for i in 0..self.running.len() {
            let command = match &mut self.running[i].kind {
                Kind::Supervised(service, child) => match service.due {
                    None => {
                        if let Some(status) = child.try_wait()? {
                            let program = service.program.display();
                            if service.restarts >= RESTARTS {
                                continue;
                            }
                            warn!(%program, %status, "ended; starting it again");
                            service.due = Some(now + FIRST_WAIT * 2u32.pow(service.restarts));
                            service.restarts += 1;
                        }
                        continue;
                    }
                    Some(due) if due <= now => {
                        service.due = None;
                        service.program.clone()
                    }
                    Some(_) => continue,
                },
                _ => continue,
            };
            let started = self.command(command.as_os_str()).spawn();
            if let Kind::Supervised(_, child) = &mut self.running[i].kind {
                match started {
                    Ok(c) => *child = c,
                    Err(e) => warn!(program = %command.display(), %e, "not started again"),
                }
            }
        }
        Ok(())
    }

    /// SESS-002: use the bus at `given`, else start one of our own in `runtime`.
    fn start_bus(&mut self, given: Option<OsString>, runtime: &Path, bus: Option<&Path>) {
        if let Some(given) = given {
            self.has_bus = true;
            self.given_bus = given.into_string().ok();
            return;
        }
        let socket = runtime.join("bus");
        let mut address = OsString::from("unix:path=");
        address.push(&socket);
        // One that nobody listens on is left of an earlier session.
        if UnixStream::connect(&socket).is_err() {
            let _ = std::fs::remove_file(&socket);
            let Some(bus) = bus else {
                info!("there is no message bus; going without");
                return;
            };
            let mut command = self.command(bus.as_os_str());
            command.arg("--socket").arg(&socket);
            if let Err(e) = self.start(bus, command) {
                warn!(%e, "no message bus");
                return;
            }
            let end = Instant::now() + BUS_WAIT;
            while UnixStream::connect(&socket).is_err() {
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
        let out = match self.running.last_mut().map(|r| &mut r.kind) {
            Some(Kind::Program(c)) => c.stdout.take(),
            _ => None,
        };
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

    /// Run the session until the compositor ends (SESS-002, SESS-004), and say what follows it
    /// (SESS-005).
    pub fn run(
        &mut self,
        programs: &Programs,
        runtime: &Path,
        given_bus: Option<OsString>,
        autostart: &[Vec<String>],
    ) -> io::Result<After> {
        self.start_bus(given_bus, runtime, programs.bus.as_deref());
        // The user's systemd is reached, and its services are found, over the bus.
        self.units = programs
            .systemctl
            .as_ref()
            .filter(|_| self.has_bus)
            .map(|s| Units::new(s.clone()));
        if self.has_bus {
            self.share_environment();
            self.start_service(units::SETTINGSD, &programs.settingsd);
        }
        self.start_compositor(programs)?;
        let compositor = self.running.len() - 1;
        if self.has_bus {
            self.share_environment();
            // The target brings notifyd, and what other packages want in a graphical session.
            self.start_service(units::SESSION, &programs.notifyd);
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
        loop {
            if self.ended.load(Ordering::Relaxed) {
                info!("asked to end");
                return Ok(After::LogIn);
            }
            if let Kind::Program(child) = &mut self.running[compositor].kind
                && let Some(status) = child.try_wait()?
            {
                info!(%status, "the compositor ended");
                return Ok(After::from_exit_code(status.code()));
            }
            self.look_after_services()?;
            std::thread::sleep(LOOK);
        }
    }

    /// SESS-003: programs that the bus or the user's systemd starts get the environment too.
    fn share_environment(&mut self) {
        if let Some(units) = &self.units
            && let Err(e) = units.import(&self.env)
        {
            warn!(%e, "the environment of the user's systemd");
        }
        if let Some(address) = &self.given_bus
            && let Err(e) = bus::share(address, &self.env)
        {
            warn!(%e, "the environment of the bus's services");
        }
    }

    /// SESS-004: end everything still running, the last started first.
    pub fn stop(&mut self) {
        while let Some(Running { name, kind }) = self.running.pop() {
            info!(name, "stopping");
            let stopped = match kind {
                Kind::Program(mut child) | Kind::Supervised(_, mut child) => end(&mut child),
                Kind::Unit(unit) => match &self.units {
                    Some(units) => units.stop(unit),
                    None => Ok(()),
                },
            };
            if let Err(e) = stopped {
                warn!(name, %e, "stopping");
            }
        }
        // The next session, or a login without a display, must not find this one's display.
        if let Some(units) = self.units.take()
            && let Err(e) = units.forget(&self.env)
        {
            warn!(%e, "the environment of the user's systemd");
        }
    }
}

fn name_of(program: &Path) -> String {
    program
        .file_name()
        .unwrap_or(program.as_os_str())
        .to_string_lossy()
        .into_owned()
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
