//! Starting programs as another user on the display's terminal (LOGIN-006 to LOGIN-008).
//!
//! The steps between root and the user need no `unsafe`: this program starts itself again with
//! [`BECOME`] ([`command`]), takes them on itself ([`become_user`]) and turns into the program.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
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
/// The first argument of the start inside a PAM session (LOGIN-014, ADR-0019).
pub const WITHIN: &str = "--within";
/// Opens a PAM session, as root: `[--authenticated] SERVICE USER TTY PROGRAM [ARGUMENT...]`. It ends as the
/// program does. With `--check` in front and no program it checks a password ([`crate::auth::ask_pam`]).
pub const PAM_SESSION: &str = "/usr/libexec/pam-session";
const AUTOMATIC_SERVICE: &str = "stormdesk-autologin";
/// How [`PAM_SESSION`] ends when PAM refuses; the program has not run then.
pub const REFUSED: i32 = 77;

pub(crate) const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
/// How long a program that was asked to end may take.
const GRACE: Duration = Duration::from_secs(5);
/// How long after a session its user's other programs are given to end.
const LEAVING: Duration = Duration::from_secs(2);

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

/// A directory in which only this daemon's own programs keep things (the greeter's): new, and
/// closed to other users.
pub fn make_private_dir(dir: &Path, uid: u32, gid: u32) -> io::Result<()> {
    remove_private_dir(dir)?;
    if let Some(base) = dir.parent() {
        fs::create_dir_all(base)?;
    }
    create(dir, uid, gid)
}

pub fn remove_private_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        // remove_dir_all does not follow links inside; a link in its place is only unlinked.
        Ok(m) if m.is_dir() => fs::remove_dir_all(dir),
        Ok(_) => fs::remove_file(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn create(dir: &Path, uid: u32, gid: u32) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(dir)?;
    chown(dir, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)))?;
    Ok(())
}

/// LOGIN-008: a user's `XDG_RUNTIME_DIR`. Other sessions of the user, over SSH say, may have the
/// same one, made by somebody else, before this session, during it and after it.
#[derive(Debug)]
pub struct RuntimeDir {
    path: PathBuf,
    /// Device and inode of the directory, if it was made here. Another one may be put or mounted
    /// in its place.
    made: Option<(u64, u64)>,
}

impl RuntimeDir {
    /// `<base>/<uid>`: as it is where the user has one, else new.
    pub fn of_user(base: &Path, uid: u32, gid: u32) -> io::Result<Self> {
        fs::create_dir_all(base)?;
        let path = base.join(uid.to_string());
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() && m.uid() == uid => {
                if m.mode() & 0o777 != 0o700 {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                }
                return Ok(Self { path, made: None });
            }
            // Not the user's: only what holds nothing is replaced.
            Ok(m) if m.is_dir() => fs::remove_dir(&path)?,
            Ok(_) => fs::remove_file(&path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        create(&path, uid, gid)?;
        let m = fs::symlink_metadata(&path)?;
        Ok(Self {
            path,
            made: Some((m.dev(), m.ino())),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The session has ended: remove the directory if it was made for it and nobody is `in_use`
    /// of it. Whether it was removed.
    pub fn leave(self, in_use: impl FnOnce() -> bool) -> io::Result<bool> {
        let ours = || {
            fs::symlink_metadata(&self.path)
                .is_ok_and(|m| m.is_dir() && self.made == Some((m.dev(), m.ino())))
        };
        if !ours() || in_use() || !ours() {
            return Ok(false);
        }
        fs::remove_dir_all(&self.path)?;
        Ok(true)
    }
}

/// Whether programs of the user `uid` still run after [`LEAVING`], in which those of a session that
/// has just ended may end too.
pub fn still_there(uid: u32) -> bool {
    let end = Instant::now() + LEAVING;
    while has_programs(Path::new("/proc"), uid) {
        if Instant::now() >= end {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Whether `proc` has a program of the user `uid` that has not ended.
fn has_programs(proc: &Path, uid: u32) -> bool {
    let Ok(entries) = fs::read_dir(proc) else {
        // Not known: somebody may be there.
        return true;
    };
    entries.flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .starts_with(|c: char| c.is_ascii_digit())
            && fs::read_to_string(e.path().join("status")).is_ok_and(|s| runs_as(&s, uid))
    })
}

/// Whether a process with this `/proc/<pid>/status` is the user's, by its real user ID, and not
/// just waiting for its parent to take note of its end.
fn runs_as(status: &str, uid: u32) -> bool {
    let field = |name: &str| {
        let line = status.lines().find_map(|l| l.strip_prefix(name))?;
        line.split_whitespace().next()
    };
    field("Uid:").and_then(|u| u.parse().ok()) == Some(uid)
        && !matches!(field("State:"), Some("Z" | "X"))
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
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(BECOME);
    spawn(command, account, groups, terminal, env, program)
}

/// As [`start`], in a session that PAM allows `account` without a password.
pub fn start_automatic(
    account: &Account,
    groups: &[u32],
    terminal: Terminal,
    env: Vec<(&'static str, OsString)>,
    program: &[OsString],
) -> io::Result<Child> {
    let command = pam_session(&[AUTOMATIC_SERVICE], account, terminal)?;
    spawn(command, account, groups, terminal, env, program)
}

/// As [`start`], in a session of PAM for `account`, whose password PAM has checked (LOGIN-016).
pub fn start_checked(
    account: &Account,
    groups: &[u32],
    terminal: Terminal,
    env: Vec<(&'static str, OsString)>,
    program: &[OsString],
) -> io::Result<Child> {
    let how = ["--authenticated", crate::auth::PAM_SERVICE];
    let command = pam_session(&how, account, terminal)?;
    spawn(command, account, groups, terminal, env, program)
}

/// This program again, within a session of PAM of the service that `how` ends with.
fn pam_session(how: &[&str], account: &Account, terminal: Terminal) -> io::Result<Command> {
    let mut command = Command::new(PAM_SESSION);
    command
        .args(how)
        .args([&account.name, &format!("tty{}", terminal.0)])
        .arg(std::env::current_exe()?)
        .arg(WITHIN);
    Ok(command)
}

/// In the start inside a PAM session: start the user's session, and end what is left of it when it has
/// ended. The answer is how it ended.
pub fn within(args: impl IntoIterator<Item = OsString>) -> io::Result<i32> {
    use std::os::unix::process::ExitStatusExt as _;

    let mut child = Command::new(std::env::current_exe()?)
        .arg(BECOME)
        .args(args)
        .spawn()?;
    let status = child.wait()?;
    stop(&mut child)?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

fn spawn(
    mut command: Command,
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
    command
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

    /// LOGIN-014, LOGIN-016: what `pam-session` is asked.
    #[test]
    fn a_session_of_pam() {
        let args = |how: &[&str]| {
            let command = pam_session(how, &ann(), Terminal(3)).unwrap();
            let args = command.get_args().map(|a| a.to_string_lossy().into_owned());
            args.collect::<Vec<_>>()
        };
        let own = std::env::current_exe().unwrap();
        let own = own.to_str().unwrap();
        let service = AUTOMATIC_SERVICE;
        assert_eq!(args(&[service]), [service, "ann", "tty3", own, WITHIN]);
        assert_eq!(
            args(&["--authenticated", "stormdesk"]),
            ["--authenticated", "stormdesk", "ann", "tty3", own, WITHIN]
        );
    }

    fn base(name: &str) -> (PathBuf, u32, u32) {
        let dir = std::env::temp_dir().join(format!("stormdesk-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        (dir, Uid::current().as_raw(), Gid::current().as_raw())
    }

    /// The greeter's directory is new and private, whatever was in its place.
    #[test]
    fn private_dir() {
        let (base, uid, gid) = base("private");
        let dir = base.join("1");
        make_private_dir(&dir, uid, gid).unwrap();
        fs::write(dir.join("old"), "").unwrap();
        make_private_dir(&dir, uid, gid).unwrap();
        assert!(!dir.join("old").exists());
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        // A link does not lead anywhere else.
        let other = base.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("kept"), "").unwrap();
        fs::remove_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&other, &dir).unwrap();
        make_private_dir(&dir, uid, gid).unwrap();
        assert!(other.join("kept").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    /// LOGIN-008-a: what another session has in the directory stays, at login and at logout.
    #[test]
    fn login_008_a_another_sessions_directory() {
        let (base, uid, gid) = base("shared");
        let path = base.join(uid.to_string());
        fs::create_dir_all(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(path.join("bus"), "").unwrap();
        let dir = RuntimeDir::of_user(&base, uid, gid).unwrap();
        assert_eq!(dir.path(), path);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o700);
        assert!(path.join("bus").exists());
        assert!(!dir.leave(|| false).unwrap());
        assert!(path.join("bus").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    /// LOGIN-008-b: one made for the session goes with it, unless others use it by then or it is
    /// not the same any more.
    #[test]
    fn login_008_b_the_sessions_own_directory() {
        let (base, uid, gid) = base("own");
        let make = || RuntimeDir::of_user(&base, uid, gid).unwrap();
        let dir = make();
        let path = dir.path().to_owned();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o700);
        fs::write(path.join("socket"), "").unwrap();
        assert!(dir.leave(|| false).unwrap());
        assert!(!path.exists());

        assert!(!make().leave(|| true).unwrap());
        assert!(path.exists(), "in use");
        fs::remove_dir(&path).unwrap();

        let dir = make();
        // The first one still exists, so that the second cannot have its inode.
        fs::rename(&path, base.join("before")).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(!dir.leave(|| false).unwrap());
        assert!(path.exists(), "somebody else's");
        fs::remove_dir(&path).unwrap();

        // A link is replaced, and what it leads to is left alone.
        let other = base.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("kept"), "").unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(make().leave(|| false).unwrap());
        assert!(other.join("kept").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn whose_programs_run() {
        let status = |state: &str| format!("Name:\tsh\nState:\t{state}\nUid:\t1000\t0\t0\t0\n");
        assert!(runs_as(&status("S (sleeping)"), 1000));
        assert!(!runs_as(&status("S (sleeping)"), 100));
        assert!(!runs_as(&status("Z (zombie)"), 1000));
        assert!(has_programs(Path::new("/proc"), Uid::current().as_raw()));
        assert!(!has_programs(Path::new("/proc"), u32::MAX - 7));
    }

    #[test]
    fn login_009_growing_delay() {
        let secs: Vec<u64> = (0..7).map(|n| delay(n).as_secs()).collect();
        assert_eq!(secs, [0, 1, 2, 4, 8, 10, 10]);
    }
}
