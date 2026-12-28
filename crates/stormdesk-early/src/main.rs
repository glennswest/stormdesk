//! `stormdesk-early`: the boot screen from the initramfs on (BOOT-009, ADR-0015), until
//! `stormdesk-login` asks for the display.
//!
//! It runs beside init and goes on over the change of the root directory, after which no path leads
//! anywhere: what it needs later is opened at the start.
#![forbid(unsafe_code)]

mod display;
mod font;

use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use rustix::fs::{Mode, OFlags, openat};
use stormdesk_compositor::backend::ioctl::vt::{self, Shows};
use stormdesk_greeter::Os;
use stormdesk_login::stages;
use stormdesk_proto::login::EARLY_SOCKET;

use display::Displays;

/// Between two pictures, where anything moves.
const FRAME: Duration = Duration::from_millis(50);
/// Between two looks at the stages and the display devices (BOOT-002).
const LOOK: Duration = Duration::from_millis(200);
/// What follows has its own picture on the display by then, or never.
const FOLLOW: Duration = Duration::from_secs(20);

fn main() -> Result<()> {
    if std::env::args_os().len() > 1 {
        println!("stormdesk-early shows the boot until stormdesk-login does. It has no options.");
        return Ok(());
    }
    let open = |path: &str| {
        rustix::fs::open(path, OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
            .with_context(|| format!("opening {path}"))
    };
    let (run, dev, sys) = (open("/run")?, open("/dev")?, open("/sys")?);
    let name = SocketAddr::from_abstract_name(EARLY_SOCKET)?;
    let asked = UnixListener::bind_addr(&name).context("another one runs already")?;
    asked.set_nonblocking(true)?;
    display::install(font::load()?)?;
    // The initramfs has the operating system's name and logo (THEME-010).
    let _ = Os::this();
    // The kernel's text stays off the display. A machine may have no terminals.
    let terminal = openat(
        &dev,
        "tty1",
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok();
    show(terminal.as_ref(), Shows::Graphics);

    let mut displays = Displays::new(dev, sys);
    let mut looked: Option<Instant> = None;
    let mut follower = loop {
        if let Some(stream) = follower(&asked) {
            break stream;
        }
        if looked.is_none_or(|at| at.elapsed() >= LOOK) {
            looked = Some(Instant::now());
            displays.look();
            displays.update(&stages::with_desktop(stages::read(&status(&run)), false));
        }
        displays.draw();
        std::thread::sleep(FRAME);
    };
    // BOOT-010: the picture stays until there is another; only the right to change it goes.
    displays.let_go();
    follower.write_all(&[1]).context("answering")?;
    let end = Instant::now() + FOLLOW;
    while !displays.replaced() {
        if Instant::now() >= end {
            show(terminal.as_ref(), Shows::Text);
            break;
        }
        std::thread::sleep(FRAME);
    }
    Ok(())
}

fn show(terminal: Option<&OwnedFd>, what: Shows) {
    if let Some(Err(e)) = terminal.map(|t| vt::show(t, what)) {
        eprintln!("stormdesk-early: the terminal: {e}");
    }
}

/// Init's file, empty while there is none.
fn status(run: &OwnedFd) -> String {
    openat(
        run,
        stages::NAME,
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(std::io::Error::from)
    .and_then(|fd| std::io::read_to_string(std::fs::File::from(fd)))
    .unwrap_or_default()
}

/// The program that wants the display, if there is one and it is root's.
fn follower(asked: &UnixListener) -> Option<UnixStream> {
    let (stream, _) = asked.accept().ok()?;
    let peer = rustix::net::sockopt::socket_peercred(&stream).ok()?;
    peer.uid.is_root().then_some(stream)
}
