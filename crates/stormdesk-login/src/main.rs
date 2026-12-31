//! `stormdesk-login`: the greeter, then the session of who logged in, and again (ADR-0013).
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::ffi::OsString;
use std::io::Read as _;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use stormdesk_login::accounts::Account;
use stormdesk_login::automatic;
use stormdesk_login::log::{self, Log};
use stormdesk_login::run::{self, RuntimeDir, Terminal};
use stormdesk_login::serve::{self, Boot, Files, Login, Outcome};
use stormdesk_login::stages;
use stormdesk_proto::ENDS_MACHINE_ENV;
use stormdesk_proto::ipc::After;
use stormdesk_proto::login::{
    BOOT_TAB, EARLY_SOCKET, KEEP_ENV, KEEP_TO_FRAME, KEEP_TO_WINDOW, LAST_TAB, LOGIN_SOCKET_ENV,
    LOGIN_TAB, LoginReply, TABS_ENV,
};
use tracing::{info, warn};

const USAGE: &str = "stormdesk-login [--vt N | --tabs | --automatic NAME|off]\n  --vt    the virtual terminal to show the desktop on (1)\n  --tabs  the boot screen, the log and four logins on virtual terminals 1 to 6\n  --automatic  log NAME in without being asked when the machine starts, or nobody";
/// The user the greeter runs as.
const GREETER_USER: &str = "stormdesk-greeter";
/// Its user and group ID where no account has that name: from a range nobody hands out, so that
/// an image needs no account for it.
const GREETER_ID: u32 = 60999;
const RUNTIME_BASE: &str = "/run/user";
/// Of these, each terminal has a directory of its own.
const SOCKET_BASE: &str = "/run/stormdesk-login";
const GREETER_BASE: &str = "/run/stormdesk-greeter";
/// BOOT-005: the first login waits for the boot no longer than this.
const BOOT_WAIT: Duration = Duration::from_secs(60);
/// Between looks at which tab is shown and how far the boot is.
const LOOK: Duration = Duration::from_millis(200);
/// SESS-005: how long the machine may take to end this program before the login is back.
const ENDING: Duration = Duration::from_secs(30);
/// LOGIN-014: how long an account that is not there yet is waited for, and between looks.
const ACCOUNT_WAIT: Duration = Duration::from_secs(30);
const ACCOUNT_LOOK: Duration = Duration::from_millis(500);
/// A run shorter than this has failed.
const SHORT: Duration = Duration::from_secs(3);

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut terminal = None;
    let mut tabs = false;
    while let Some(a) = args.next() {
        match a.to_str() {
            Some(run::BECOME) => bail!("starting the session: {}", run::become_user(args)),
            Some(run::WITHIN) => {
                std::process::exit(run::within(args).context("starting the session")?)
            }
            Some("--vt") => {
                let n = args.next().and_then(|n| n.to_str()?.parse().ok());
                terminal = Some(n.filter(|n| (1..=63).contains(n)).context(USAGE)?);
            }
            Some("--tabs") => tabs = true,
            Some("--automatic") => {
                let name = args.next().and_then(|n| n.into_string().ok());
                return set_automatic(&name.filter(|_| args.next().is_none()).context(USAGE)?);
            }
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => bail!("unknown argument {}\n{USAGE}", a.to_string_lossy()),
        }
    }
    if tabs && terminal.is_some() {
        bail!("--tabs has terminals of its own\n{USAGE}");
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    if !nix::unistd::Uid::effective().is_root() {
        bail!("stormdesk-login runs as root");
    }
    let files = Files("/etc".into());
    if !tabs {
        let login = Login::new(files.clone(), None, run::PAM_SESSION.into());
        let terminal = Terminal(terminal.unwrap_or(1));
        match serve_terminal(&login, &files, terminal, false, true) {}
    }
    let log = Arc::new(Log::default());
    log::follow(&log).context("following the log")?;
    let login = Login::new(
        files.clone(),
        Some(Boot::new(stages::FILE.into(), log)),
        run::PAM_SESSION.into(),
    );
    // BOOT-008: a terminal that is open is in use, so nobody starts a login of their own on it.
    let _held: Vec<std::fs::File> = (BOOT_TAB..=LAST_TAB)
        .filter_map(|tab| run::hold(Terminal(tab)).ok())
        .collect();
    let taken = take_from_early();
    // BOOT-001: each tab on its own; none of them ends.
    std::thread::scope(|scope| {
        for tab in BOOT_TAB..=LAST_TAB {
            let (login, files) = (&login, &files);
            scope.spawn(move || {
                wait_for_turn(login, tab);
                // The first login begins behind the boot screen.
                let keep = tab == LOGIN_TAB || (taken && tab == BOOT_TAB);
                serve_terminal(login, files, Terminal(tab), keep, tab == LOGIN_TAB)
            });
        }
    });
    Ok(())
}

/// LOGIN-015: `name` is logged in when the machine starts, or nobody if it is `off`.
fn set_automatic(name: &str) -> Result<()> {
    if !nix::unistd::Uid::effective().is_root() {
        bail!("only root can change the automatic login");
    }
    let name = (name != "off").then_some(name);
    if let Some(name) = name {
        let passwd = std::fs::read_to_string("/etc/passwd").context("reading the accounts")?;
        automatic::account(&passwd, name)
            .with_context(|| format!("{name} is not a user who can log in"))?;
    }
    automatic::set(Path::new(automatic::FILE), 0, name)
        .with_context(|| format!("changing {}", automatic::FILE))
}

/// BOOT-010: get the display from the early boot screen. Whether there was one.
fn take_from_early() -> bool {
    let ask = || -> std::io::Result<()> {
        let name = SocketAddr::from_abstract_name(EARLY_SOCKET)?;
        let mut stream = UnixStream::connect_addr(&name)?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.read_exact(&mut [0])
    };
    match ask() {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => false,
        Err(e) => {
            warn!(%e, "the early boot screen does not answer");
            false
        }
    }
}

/// BOOT-005: return when `tab` is to start.
fn wait_for_turn(login: &Login, tab: u8) {
    let end = Instant::now() + BOOT_WAIT;
    let due = || match tab {
        BOOT_TAB => true,
        LOGIN_TAB => {
            Instant::now() >= end || login.boot().is_none_or(|b| stages::settled(&b.stages()))
        }
        _ => false,
    };
    while !due() && run::shown() != Some(tab) {
        std::thread::sleep(LOOK);
    }
}

/// Greeter and session on `terminal`, one after the other, for ever. The first one keeps what the
/// display shows until it has something itself, if `keep`. Before the first one comes the automatic login,
/// if this is the terminal for it.
fn serve_terminal(
    login: &Login,
    files: &Files,
    terminal: Terminal,
    mut keep: bool,
    automatic: bool,
) -> Infallible {
    if automatic {
        match log_in_automatically(login, files, terminal, keep) {
            // The session's picture has been there since.
            Ok(was) => keep &= !was,
            Err(e) => warn!("no automatic login: {e:#}"),
        }
    }
    let mut short = 0;
    loop {
        let began = Instant::now();
        let ended = greet(login, files, terminal, std::mem::take(&mut keep)).and_then(|who| {
            who.map_or(Ok(()), |account| {
                // LOGIN-016.
                let start: Start = if login.has_pam() {
                    run::start_checked
                } else {
                    run::start
                };
                let ended = session(&account, files, terminal, start, false);
                login.left(account.uid);
                follow(ended?);
                Ok(())
            })
        });
        if let Err(e) = ended {
            warn!(terminal = terminal.0, "{e:#}");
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

/// LOGIN-013, LOGIN-014: the session of the user in `login.conf`, to its end. Whether there was one.
fn log_in_automatically(
    login: &Login,
    files: &Files,
    terminal: Terminal,
    keep: bool,
) -> Result<bool> {
    let end = Instant::now() + ACCOUNT_WAIT;
    let chosen = automatic::choose(
        || automatic::read(Path::new(automatic::FILE), 0),
        || files.read("passwd"),
        || {
            std::thread::sleep(ACCOUNT_LOOK);
            Instant::now() < end
        },
    );
    let Some(account) = chosen.map_err(anyhow::Error::msg)? else {
        return Ok(false);
    };
    let Ok(account) = login.enter(account, terminal.0) else {
        bail!("the user is logged in already");
    };
    info!(name = account.name, "logging in automatically");
    login.ready(terminal.0);
    let ended = session(&account, files, terminal, run::start_automatic, keep);
    login.left(account.uid);
    follow(ended?);
    Ok(true)
}

/// How a session is started: [`run::start`], [`run::start_checked`] or [`run::start_automatic`].
type Start = fn(
    &Account,
    &[u32],
    Terminal,
    Vec<(&'static str, OsString)>,
    &[OsString],
) -> std::io::Result<std::process::Child>;

/// SESS-005: do what was asked for when the session ended.
fn follow(after: After) {
    let command = match after {
        After::LogIn => return,
        After::Restart => "reboot",
        After::ShutDown => "poweroff",
    };
    match serve::end_machine(command) {
        LoginReply::Failed { message } => warn!(message, "the machine does not end"),
        _ => std::thread::sleep(ENDING),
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

/// Show the greeter, or what else the tab has, until somebody has logged in. `None` when it ended
/// without that.
fn greet(login: &Login, files: &Files, terminal: Terminal, keep: bool) -> Result<Option<Account>> {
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
    let own_dir = |base: &str| -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(base)?;
        Ok(Path::new(base).join(terminal.0.to_string()))
    };
    let (listener, socket) = own_dir(SOCKET_BASE)
        .and_then(|dir| serve::listen(&dir, greeter.uid, greeter.gid))
        .context("the greeter's socket")?;
    let runtime = own_dir(GREETER_BASE)
        .and_then(|dir| {
            run::make_private_dir(&dir, greeter.uid, greeter.gid)?;
            Ok(dir)
        })
        .context("the greeter's runtime directory")?;
    let mut env = run::environment(&greeter, &runtime, terminal, "greeter", lang());
    env.push((LOGIN_SOCKET_ENV, socket.into()));
    if login.boot().is_some() {
        env.push((TABS_ENV, "1".into()));
    }
    if keep {
        env.push((KEEP_ENV, KEEP_TO_WINDOW.into()));
    }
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
            Ok(Some(mut stream)) => match login.converse(&mut stream, terminal.0) {
                Ok(Outcome::LoggedIn(account)) => break Some(account),
                Ok(Outcome::Gone) => {}
                Err(e) => warn!(%e, "talking with the greeter"),
            },
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => warn!(%e, "the greeter's connection"),
        }
    };
    finish(&mut child, terminal, || run::remove_private_dir(&runtime));
    Ok(who)
}

/// Run `account`'s session to its end, and say what follows it.
fn session(
    account: &Account,
    files: &Files,
    terminal: Terminal,
    start: Start,
    keep: bool,
) -> Result<After> {
    let runtime = RuntimeDir::of_user(Path::new(RUNTIME_BASE), account.uid, account.gid)
        .context("the user's runtime directory")?;
    let mut env = run::environment(account, runtime.path(), terminal, "user", lang());
    env.push((ENDS_MACHINE_ENV, "1".into()));
    if keep {
        env.push((KEEP_ENV, KEEP_TO_FRAME.into()));
    }
    env.extend(layout());
    let mut child = start(
        account,
        &files.groups(account),
        terminal,
        env,
        &[own("stormdesk-session")],
    )
    .context("starting the session")?;
    let status = child.wait();
    info!(name = account.name, ?status, "the session ended");
    finish(&mut child, terminal, || {
        let removed = runtime.leave(|| run::still_there(account.uid))?;
        info!(name = account.name, removed, "the runtime directory");
        Ok(())
    });
    let code = status.ok().and_then(|s| s.code());
    if code == Some(run::REFUSED) {
        bail!("PAM refused {}", account.name);
    }
    Ok(After::from_exit_code(code))
}

fn finish(
    child: &mut std::process::Child,
    terminal: Terminal,
    remove: impl FnOnce() -> std::io::Result<()>,
) {
    if let Err(e) = run::stop(child) {
        warn!(%e, "ending the programs on the display");
    }
    if let Err(e) = remove() {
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
