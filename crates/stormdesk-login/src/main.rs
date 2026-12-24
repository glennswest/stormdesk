//! `stormdesk-login`: the greeter, then the session of who logged in, and again (ADR-0013).
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use stormdesk_login::accounts::Account;
use stormdesk_login::run::{self, Terminal};
use stormdesk_login::serve::{self, Files, Login, Outcome};
use stormdesk_proto::login::LOGIN_SOCKET_ENV;
use tracing::{info, warn};

const USAGE: &str =
    "stormdesk-login [--vt N]\n  --vt  the virtual terminal to show the desktop on (1)";
/// The user the greeter runs as.
const GREETER_USER: &str = "stormdesk-greeter";
/// Its user and group ID where no account has that name: from a range nobody hands out, so that
/// an image needs no account for it.
const GREETER_ID: u32 = 60999;
const RUNTIME_BASE: &str = "/run/user";
const SOCKET_DIR: &str = "/run/stormdesk-login";
/// A run shorter than this has failed.
const SHORT: Duration = Duration::from_secs(3);

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut terminal = Terminal(1);
    while let Some(a) = args.next() {
        match a.to_str() {
            Some(run::BECOME) => bail!("starting the session: {}", run::become_user(args)),
            Some("--vt") => {
                let n = args.next().and_then(|n| n.to_str()?.parse().ok());
                terminal = Terminal(n.filter(|n| (1..=63).contains(n)).context(USAGE)?);
            }
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => bail!("unknown argument {}\n{USAGE}", a.to_string_lossy()),
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    if !nix::unistd::Uid::effective().is_root() {
        bail!("stormdesk-login runs as root");
    }
    let files = Files("/etc".into());
    let mut login = Login::new(files.clone());
    let mut short = 0;
    loop {
        let began = Instant::now();
        let ended = greet(&mut login, &files, terminal)
            .and_then(|who| who.map_or(Ok(()), |account| session(&account, &files, terminal)));
        if let Err(e) = ended {
            warn!("{e:#}");
        }
        // LOGIN-009.
        short = if began.elapsed() < SHORT {
            short + 1
        } else {
            0
        };
        std::thread::sleep(run::delay(short));
    }
}

/// One of stormdesk's own programs: beside this one, else where packages put them.
fn own(program: &str) -> OsString {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(program))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| Path::new("/usr/bin").join(program))
        .into()
}

/// Show the greeter until somebody has logged in. `None` when it ended without that.
fn greet(login: &mut Login, files: &Files, terminal: Terminal) -> Result<Option<Account>> {
    let greeter = files
        .accounts()
        .into_iter()
        .find(|a| a.name == GREETER_USER)
        .unwrap_or_else(|| Account {
            name: GREETER_USER.into(),
            uid: GREETER_ID,
            gid: GREETER_ID,
            full_name: String::new(),
            home: "/".into(),
            shell: "/sbin/nologin".into(),
        });
    let (listener, socket) = serve::listen(Path::new(SOCKET_DIR), greeter.uid, greeter.gid)
        .context("the greeter's socket")?;
    let runtime = run::make_runtime_dir(Path::new(RUNTIME_BASE), greeter.uid, greeter.gid)
        .context("the greeter's runtime directory")?;
    let mut env = run::environment(&greeter, &runtime, terminal, "greeter", lang());
    env.push((LOGIN_SOCKET_ENV, socket.into()));
    env.extend(layout());
    let program = [
        own("stormdesk-compositor"),
        "--backend".into(),
        "drm".into(),
        "--shell".into(),
        own("stormdesk-greeter"),
    ];
    let mut child = run::start(&greeter, &files.groups(&greeter), terminal, env, &program)
        .context("starting the greeter")?;
    let who = loop {
        if let Some(status) = child.try_wait()? {
            warn!(%status, "the greeter ended");
            break None;
        }
        match serve::accept(&listener, greeter.uid) {
            Ok(Some(mut stream)) => match login.converse(&mut stream) {
                Ok(Outcome::LoggedIn(account)) => break Some(account),
                Ok(Outcome::Gone) => {}
                Err(e) => warn!(%e, "talking with the greeter"),
            },
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => warn!(%e, "the greeter's connection"),
        }
    };
    finish(&mut child, &runtime, terminal);
    Ok(who)
}

/// Run `account`'s session to its end.
fn session(account: &Account, files: &Files, terminal: Terminal) -> Result<()> {
    let runtime = run::make_runtime_dir(Path::new(RUNTIME_BASE), account.uid, account.gid)
        .context("the user's runtime directory")?;
    let mut env = run::environment(account, &runtime, terminal, "user", lang());
    env.extend(layout());
    let mut child = run::start(
        account,
        &files.groups(account),
        terminal,
        env,
        &[own("stormdesk-session")],
    )
    .context("starting the session")?;
    let status = child.wait();
    info!(name = account.name, ?status, "the session ended");
    finish(&mut child, &runtime, terminal);
    Ok(())
}

fn finish(child: &mut std::process::Child, runtime: &Path, terminal: Terminal) {
    if let Err(e) = run::stop(child) {
        warn!(%e, "ending the programs on the display");
    }
    if let Err(e) = run::remove_runtime_dir(runtime) {
        warn!(%e, "removing the runtime directory");
    }
    if let Err(e) = run::take_back(terminal) {
        warn!(%e, "taking the terminal back");
    }
}

/// LOGIN-011: the machine's keyboard layout, from `XKBLAYOUT` in `/etc/vconsole.conf`, by the name
/// the keymap library reads it from.
fn layout() -> Option<(&'static str, OsString)> {
    let conf = std::fs::read_to_string("/etc/vconsole.conf").ok()?;
    let line = conf
        .lines()
        .find_map(|l| l.trim().strip_prefix("XKBLAYOUT="))?;
    let layout = line.trim_matches('"');
    (!layout.is_empty()).then(|| ("XKB_DEFAULT_LAYOUT", layout.into()))
}

/// The machine's language: `LANG` of this process, else `/etc/locale.conf`.
fn lang() -> Option<OsString> {
    std::env::var_os("LANG").or_else(|| {
        let conf = std::fs::read_to_string("/etc/locale.conf").ok()?;
        let line = conf.lines().find_map(|l| l.trim().strip_prefix("LANG="))?;
        Some(line.trim_matches('"').into())
    })
}
