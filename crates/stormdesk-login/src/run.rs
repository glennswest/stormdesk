//! Starting programs as another user on the display's terminal (LOGIN-006 to LOGIN-008).
//!
//! The steps between root and the user need no `unsafe`: this program starts itself again with
//! [`BECOME`] ([`command`]), takes them on itself ([`become_user`]) and turns into the program.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nix::fcntl::OFlag;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Gid, Pid, Uid, chown, setgid, setgroups, setuid};

use crate::accounts::Account;

/// The first argument of the second start.
pub const BECOME: &str = "--become";

const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
/// How long a program that was asked to end may take.
const GRACE: Duration = Duration::from_secs(5);

/// The virtual terminal the desktop is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminal(pub u8);

impl Terminal {
    fn path(self) -> PathBuf {
        format!("/dev/tty{}", self.0).into()
    }
}

/// Open `terminal`, which is in use as long as the file is.
pub fn hold(terminal: Terminal) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .custom_flags(OFlag::O_NOCTTY.bits())
        .open(terminal.path())
}

/// The virtual terminal on the display now.
pub fn shown() -> Option<u8> {
    let active = fs::read_to_string("/sys/class/tty/tty0/active").ok()?;
    active.trim().strip_prefix("tty")?.parse().ok()
}

/// LOGIN-008: make `<base>/<uid>`, the user's own and closed to others. What an earlier session
/// left there is removed first.
pub fn make_runtime_dir(base: &Path, uid: u32, gid: u32) -> io::Result<PathBuf> {
    fs::create_dir_all(base)?;
    let dir = base.join(uid.to_string());
    remove_runtime_dir(&dir)?;
    DirBuilder::new().mode(0o700).create(&dir)?;
    chown(&dir, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)))?;
    Ok(dir)
}

pub fn remove_runtime_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        // remove_dir_all does not follow links inside; a link in its place is only unlinked.
        Ok(m) if m.is_dir() => fs::remove_dir_all(dir),
        Ok(_) => fs::remove_file(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// LOGIN-007: everything in the environment of `account`'s programs.
pub fn environment(
    account: &Account,
    runtime: &Path,
    terminal: Terminal,
    class: &str,
    lang: Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    vec![
        ("HOME", account.home.clone().into()),
        ("USER", account.name.clone().into()),
        ("LOGNAME", account.name.clone().into()),
        ("SHELL", account.shell.clone().into()),
        ("PATH", PATH.into()),
        ("LANG", lang.unwrap_or_else(|| "C.UTF-8".into())),
        ("XDG_RUNTIME_DIR", runtime.into()),
        ("XDG_SESSION_TYPE", "wayland".into()),
        ("XDG_SESSION_CLASS", class.into()),
        ("XDG_CURRENT_DESKTOP", "stormdesk".into()),
        ("XDG_SESSION_DESKTOP", "stormdesk".into()),
        ("XDG_SEAT", "seat0".into()),
        ("XDG_VTNR", terminal.0.to_string().into()),
    ]
}

/// The arguments of the second start, after [`BECOME`].
fn arguments(account: &Account, groups: &[u32], program: &[OsString]) -> Vec<OsString> {
    let groups: Vec<String> = groups.iter().map(u32::to_string).collect();
    let mut args: Vec<OsString> = vec![
        account.uid.to_string().into(),
        account.gid.to_string().into(),
        groups.join(",").into(),
        account.home.clone().into(),
    ];
    args.extend_from_slice(program);
    args
}

/// Start `program` as `account` on `terminal`, as the leader of a session of its own.
pub fn start(
    account: &Account,
    groups: &[u32],
    terminal: Terminal,
    env: Vec<(&'static str, OsString)>,
    program: &[OsString],
) -> io::Result<Child> {
    let path = terminal.path();
    // The user's programs may open the terminal they are on; nobody else's may.
    chown(&path, Some(Uid::from_raw(account.uid)), None)?;
    // Not this process's own terminal: a daemon that init started leads a session without one, so
    // opening it would make it so, and the program could not have it.
    let tty = hold(terminal)?;
    Command::new(std::env::current_exe()?)
        .arg(BECOME)
        .args(arguments(account, groups, program))
        .env_clear()
        .envs(env)
        .stdin(Stdio::from(tty))
        .spawn()
}

/// The terminal is root's again once the user's programs are gone.
pub fn take_back(terminal: Terminal) -> io::Result<()> {
    let path = terminal.path();
    if fs::metadata(&path)?.uid() != 0 {
        chown(&path, Some(Uid::from_raw(0)), None)?;
    }
    Ok(())
}

/// In the second start: become the user and then the program. Returns only what went wrong.
pub fn become_user(args: impl IntoIterator<Item = OsString>) -> io::Error {
    match steps(args.into_iter().collect()) {
        Ok(never) => match never {},
        Err(e) => e,
    }
}

fn steps(args: Vec<OsString>) -> io::Result<std::convert::Infallible> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, "bad arguments");
    let [uid, gid, groups, home, program, rest @ ..] = &args[..] else {
        return Err(bad());
    };
    let id = |s: &OsString| {
        s.to_str()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(bad)
    };
    let (uid, gid) = (id(uid)?, id(gid)?);
    let groups: Vec<Gid> = groups
        .to_str()
        .ok_or_else(bad)?
        .split(',')
        .map(|g| g.parse().map(Gid::from_raw).map_err(|_| bad()))
        .collect::<io::Result<_>>()?;
    if uid == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the desktop does not run as root",
        ));
    }
    rustix::process::setsid()?;
    rustix::process::ioctl_tiocsctty(io::stdin())?;
    setgroups(&groups)?;
    setgid(Gid::from_raw(gid))?;
    setuid(Uid::from_raw(uid))?;
    if setuid(Uid::from_raw(0)).is_ok() {
        return Err(io::Error::other("root could be had back"));
    }
    if std::env::set_current_dir(home).is_err() {
        std::env::set_current_dir("/")?;
    }
    let e = Command::new(program).args(rest).exec();
    Err(io::Error::new(
        e.kind(),
        format!("{}: {e}", program.to_string_lossy()),
    ))
}

/// Ask everything `child` leads to end, and make it after [`GRACE`].
pub fn stop(child: &mut Child) -> io::Result<()> {
    let group = i32::try_from(child.id())
        .map(Pid::from_raw)
        .map_err(io::Error::other)?;
    if child.try_wait()?.is_none() {
        // An error means it has just gone.
        let _ = killpg(group, Signal::SIGTERM);
        let end = Instant::now() + GRACE;
        while child.try_wait()?.is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    // Whatever is left of its session's first group, too.
    let _ = killpg(group, Signal::SIGKILL);
    child.wait()?;
    Ok(())
}

/// LOGIN-009: how long to wait before the next start, after `short` runs in a row that ended
/// at once.
pub fn delay(short: u32) -> Duration {
    match short {
        0 => Duration::ZERO,
        n => Duration::from_secs(1 << (n - 1).min(4)).min(Duration::from_secs(10)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ann() -> Account {
        Account {
            name: "ann".into(),
            uid: 1000,
            gid: 1000,
            full_name: String::new(),
            home: "/home/ann".into(),
            shell: "/bin/sh".into(),
        }
    }

    #[test]
    fn login_007_environment() {
        let env = environment(
            &ann(),
            Path::new("/run/user/1000"),
            Terminal(1),
            "user",
            None,
        );
        let get = |k| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        assert_eq!(get("HOME"), Some("/home/ann".into()));
        assert_eq!(get("XDG_VTNR"), Some("1".into()));
        assert_eq!(get("XDG_RUNTIME_DIR"), Some("/run/user/1000".into()));
        assert_eq!(get("LANG"), Some("C.UTF-8".into()));
    }

    #[test]
    fn login_007_arguments() {
        let args = arguments(&ann(), &[1000, 10], &["prog".into(), "-x".into()]);
        assert_eq!(args, ["1000", "1000", "1000,10", "/home/ann", "prog", "-x"]);
    }

    /// Nothing runs as root, and bad arguments start nothing.
    #[test]
    fn root_is_refused() {
        let run = |a: &[&str]| become_user(a.iter().map(OsString::from)).kind();
        assert_eq!(
            run(&["0", "0", "0", "/", "true"]),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            run(&["x", "0", "0", "/", "true"]),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(run(&["1", "1", "1", "/"]), io::ErrorKind::InvalidInput);
    }

    /// LOGIN-008: the directory is new and private, whatever was in its place.
    #[test]
    fn login_008_runtime_dir() {
        let base = std::env::temp_dir().join(format!("stormdesk-run-{}", std::process::id()));
        let (uid, gid) = (Uid::current().as_raw(), Gid::current().as_raw());
        let dir = make_runtime_dir(&base, uid, gid).unwrap();
        fs::write(dir.join("old"), "").unwrap();
        let dir = make_runtime_dir(&base, uid, gid).unwrap();
        assert!(!dir.join("old").exists());
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        // A link does not lead anywhere else.
        let other = base.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("kept"), "").unwrap();
        fs::remove_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&other, &dir).unwrap();
        make_runtime_dir(&base, uid, gid).unwrap();
        assert!(other.join("kept").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn login_009_growing_delay() {
        let secs: Vec<u64> = (0..7).map(|n| delay(n).as_secs()).collect();
        assert_eq!(secs, [0, 1, 2, 4, 8, 10, 10]);
    }
}
