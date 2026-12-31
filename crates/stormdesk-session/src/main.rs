//! `stormdesk-session`: a user's desktop from login to logout (specs/session.md).
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use stormdesk_session::{Programs, Session, autostart};

const USAGE: &str = "stormdesk-session [--backend drm|nested|headless]";

/// One of stormdesk's own programs: beside this one, else on the `PATH`.
fn own(program: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(program))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| program.into())
}

fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

/// The autostart directories, the user's first (XDG Base Directory Specification).
fn autostart_dirs() -> Vec<PathBuf> {
    let set = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    let user = set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|h| Path::new(&h).join(".config")));
    let system = set("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
    user.into_iter()
        .chain(std::env::split_paths(&system))
        .map(|d| d.join("autostart"))
        .collect()
}

fn main() -> Result<ExitCode> {
    let mut backend = "drm".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--backend" => backend = args.next().context(USAGE)?,
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let programs = Programs {
        bus: Some(own("stormdesk-bus")),
        // The directory is there while the user's own systemd runs.
        systemctl: on_path("systemctl")
            .filter(|_| Path::new(&runtime).join("systemd/private").exists()),
        settingsd: own("stormdesk-settingsd"),
        compositor: own("stormdesk-compositor"),
        shell: own("stormdesk-shell"),
        notifyd: own("stormdesk-notifyd"),
        backend,
    };
    let mut session = Session::new();
    for signal in [SIGTERM, SIGINT, SIGHUP] {
        signal_hook::flag::register(signal, session.ended()).context("signals")?;
    }
    let ran = session.run(
        &programs,
        Path::new(&runtime),
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS"),
        &autostart::commands(&autostart_dirs()),
    );
    session.stop();
    // SESS-005: `stormdesk-login` sees by it what the machine does next.
    Ok(ran.context("the session")?.exit_code().into())
}
