//! Answering the greeter.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
use nix::unistd::{Gid, Uid, chown};
use stormdesk_proto::PROTO_VERSION;
use stormdesk_proto::ipc::{FrameError, read_frame, write_frame};
use stormdesk_proto::login::{GreeterRequest, LOGIN_TAB, LoginReply, Stage};
use tracing::{info, warn};

use crate::accounts::{self, Account};
use crate::auth;
use crate::lockout::Lockout;
use crate::log::Log;
use crate::stages;

/// How long the greeter may take over one message once it has begun.
const PATIENCE: Duration = Duration::from_secs(5);

/// Where the account files are; `/etc`, but in tests.
#[derive(Debug, Clone)]
pub struct Files(pub PathBuf);

impl Files {
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_else(|e| {
            warn!(name, %e, "reading the accounts");
            String::new()
        })
    }

    pub fn accounts(&self) -> Vec<Account> {
        accounts::accounts(&self.read("passwd"))
    }

    pub fn groups(&self, account: &Account) -> Vec<u32> {
        accounts::groups(&self.read("group"), account)
    }
}

/// What the greeter's conversation came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Start this user's session.
    LoggedIn(Account),
    /// The greeter closed the connection.
    Gone,
}

/// What the boot screen and the log show (BOOT).
#[derive(Debug)]
pub struct Boot {
    /// Init's file.
    pub status: PathBuf,
    pub log: Arc<Log>,
    /// The greeter of the first login has said hello.
    login_ready: AtomicBool,
}

impl Boot {
    pub fn new(status: PathBuf, log: Arc<Log>) -> Self {
        Self {
            status,
            log,
            login_ready: AtomicBool::new(false),
        }
    }

    pub fn stages(&self) -> Vec<Stage> {
        // Without the file there is nothing to say about the boot but what we know.
        stages::read(&fs::read_to_string(&self.status).unwrap_or_default())
    }
}

/// What answers the greeters, on every tab the same.
#[derive(Debug)]
pub struct Login {
    files: Files,
    lockout: Mutex<Lockout>,
    /// The users who are logged in, and on which terminal (LOGIN-012).
    sessions: Mutex<HashMap<u32, u8>>,
    /// Where the display has tabs.
    boot: Option<Boot>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Login {
    pub fn new(files: Files, boot: Option<Boot>) -> Self {
        Self {
            files,
            lockout: Mutex::default(),
            sessions: Mutex::default(),
            boot,
        }
    }

    pub fn boot(&self) -> Option<&Boot> {
        self.boot.as_ref()
    }

    /// The first login has something to show: the boot screen leads to it.
    pub fn ready(&self, terminal: u8) {
        if let Some(boot) = self.boot().filter(|_| terminal == LOGIN_TAB) {
            boot.login_ready.store(true, Ordering::Relaxed);
        }
    }

    /// The session of the user `uid` has ended.
    pub fn left(&self, uid: u32) {
        lock(&self.sessions).remove(&uid);
    }

    /// LOGIN-012: `account` is on `terminal` from now on, unless it is on another.
    pub fn enter(&self, account: Account, terminal: u8) -> Result<Account, LoginReply> {
        let mut sessions = lock(&self.sessions);
        if let Some(on) = sessions.get(&account.uid) {
            return Err(LoginReply::Failed {
                message: format!("You are logged in already. Press Ctrl+Alt+F{on} to go there."),
            });
        }
        sessions.insert(account.uid, terminal);
        Ok(account)
    }

    /// LOGIN-003 to LOGIN-005.
    fn check(&self, name: &str, password: &str, now: Instant) -> Result<Account, LoginReply> {
        let refused = |wait: Option<Duration>| LoginReply::Refused {
            wait_seconds: wait.map_or(0, |w| {
                u32::try_from(w.as_millis().div_ceil(1000)).unwrap_or(u32::MAX)
            }),
        };
        let waiting = lock(&self.lockout).wait(name, now);
        if let wait @ Some(_) = waiting {
            return Err(refused(wait));
        }
        let account = self
            .files
            .accounts()
            .into_iter()
            .find(|a| a.name == name && a.uid != 0 && a.has_shell());
        let shadow = self.files.read("shadow");
        let today = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() / 86_400);
        let hash = account
            .as_ref()
            .and_then(|a| accounts::password_hash(&shadow, &a.name, today));
        // Always checked, so that the time taken does not tell whether the account exists.
        let right = auth::is_right(password, hash);
        match account {
            Some(account) if right => {
                lock(&self.lockout).right(name);
                Ok(account)
            }
            _ => {
                let mut lockout = lock(&self.lockout);
                lockout.wrong(name, now);
                // The name may be a password typed in the wrong field.
                warn!("a login was refused");
                Err(refused(lockout.wait(name, now)))
            }
        }
    }

    /// Talk with the greeter on `terminal` until somebody has logged in or it is gone.
    pub fn converse(&self, stream: &mut UnixStream, terminal: u8) -> Result<Outcome, FrameError> {
        loop {
            let request = match read_frame(stream) {
                Ok(r) => r,
                Err(FrameError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(Outcome::Gone);
                }
                Err(e) => return Err(e),
            };
            let reply = match request {
                GreeterRequest::Hello { .. } => {
                    self.ready(terminal);
                    LoginReply::Welcome {
                        proto_version: PROTO_VERSION,
                        host: nix::unistd::gethostname()
                            .map(|h| h.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        people: accounts::people(&self.files.accounts()),
                    }
                }
                GreeterRequest::Login { name, password } => {
                    match self
                        .check(&name, &password, Instant::now())
                        .and_then(|account| self.enter(account, terminal))
                    {
                        Ok(account) => {
                            info!(name = account.name, "logged in");
                            // A greeter that has just gone still leads to the session.
                            if let Err(e) = write_frame(stream, &LoginReply::Accepted) {
                                warn!(%e, "telling the greeter");
                            }
                            return Ok(Outcome::LoggedIn(account));
                        }
                        Err(refused) => refused,
                    }
                }
                GreeterRequest::Restart => end_machine("reboot"),
                GreeterRequest::ShutDown => end_machine("poweroff"),
                GreeterRequest::Stages => {
                    let login_ready = self
                        .boot()
                        .is_some_and(|b| b.login_ready.load(Ordering::Relaxed));
                    let stages = self.boot().map(Boot::stages).unwrap_or_default();
                    LoginReply::Stages {
                        stages: stages::with_desktop(stages, login_ready),
                        login_ready,
                    }
                }
                GreeterRequest::Log { from } => {
                    let (lines, next) = self
                        .boot()
                        .map_or_else(|| (Vec::new(), from), |b| b.log.since(from));
                    LoginReply::Log { lines, next }
                }
            };
            write_frame(stream, &reply)?;
        }
    }
}

/// LOGIN-010, SESS-005: the system's own command, so that it ends in its own order.
pub fn end_machine(command: &str) -> LoginReply {
    info!(command, "asked for");
    match Command::new(command).status() {
        Ok(s) if s.success() => LoginReply::Ending,
        Ok(s) => LoginReply::Failed {
            message: format!("{command}: {s}"),
        },
        Err(e) => LoginReply::Failed {
            message: format!("{command}: {e}"),
        },
    }
}

/// LOGIN-006: a socket in `dir` that only the user `uid` can reach.
pub fn listen(dir: &Path, uid: u32, gid: u32) -> io::Result<(UnixListener, PathBuf)> {
    crate::run::remove_private_dir(dir)?;
    fs::DirBuilder::new().mode(0o750).create(dir)?;
    chown(dir, None, Some(Gid::from_raw(gid)))?;
    let path = dir.join("login.sock");
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    chown(&path, Some(Uid::from_raw(uid)), None)?;
    listener.set_nonblocking(true)?;
    Ok((listener, path))
}

/// The greeter's connection, if there is one: from the user `uid` and nobody else.
pub fn accept(listener: &UnixListener, uid: u32) -> io::Result<Option<UnixStream>> {
    let stream = match listener.accept() {
        Ok((stream, _)) => stream,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
        Err(e) => return Err(e),
    };
    let peer = getsockopt(&stream, PeerCredentials)?;
    if peer.uid() != uid {
        warn!(uid = peer.uid(), "not the greeter; connection closed");
        return Ok(None);
    }
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(PATIENCE))?;
    Ok(Some(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "$6$saltstring$PVYFhgSwikjh/62IaEhZMC74zKR/yfdDq8qPS0qqDr7JYfIR1WhcejWDPRK6jjuXOXb6nhMb75pbL0COxWGEN0";

    fn files(name: &str) -> Files {
        let dir =
            std::env::temp_dir().join(format!("stormdesk-login-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("passwd"),
            "root:x:0:0::/root:/bin/sh\nann:x:1000:1000:Ann:/home/ann:/bin/sh\n\
             off:x:1001:1001::/:/sbin/nologin\n",
        )
        .unwrap();
        fs::write(
            dir.join("shadow"),
            format!("root:{HASH}:1::::::\nann:{HASH}:1::::::\noff:{HASH}:1::::::\n"),
        )
        .unwrap();
        fs::write(dir.join("group"), "").unwrap();
        Files(dir)
    }

    /// LOGIN-004, LOGIN-005: every refusal is the same until there are too many.
    #[test]
    fn refusals() {
        let files = files("refusals");
        let login = Login::new(files.clone(), None);
        let now = Instant::now();
        let same = Err(LoginReply::Refused { wait_seconds: 0 });
        for (name, password) in [
            ("root", "storm desk"),
            ("off", "storm desk"),
            ("bob", "storm desk"),
            ("ann", "wrong"),
        ] {
            assert_eq!(login.check(name, password, now), same, "{name}");
        }
        assert!(login.check("ann", "storm desk", now).is_ok());
        for _ in 0..5 {
            let _ = login.check("ann", "wrong", now);
        }
        assert_eq!(
            login.check("ann", "storm desk", now),
            Err(LoginReply::Refused { wait_seconds: 30 })
        );
        let later = now + Duration::from_secs(30);
        assert!(login.check("ann", "storm desk", later).is_ok());
        fs::remove_dir_all(files.0).unwrap();
    }

    /// LOGIN-012-a.
    #[test]
    fn login_012_a_one_session_each() {
        let files = files("sessions");
        let login = Login::new(files.clone(), None);
        let ann = || login.check("ann", "storm desk", Instant::now()).unwrap();
        assert!(login.enter(ann(), 3).is_ok());
        let Err(LoginReply::Failed { message }) = login.enter(ann(), 5) else {
            panic!("logged in twice");
        };
        assert!(message.contains("Ctrl+Alt+F3"), "{message}");
        login.left(1000);
        assert!(login.enter(ann(), 5).is_ok());
        fs::remove_dir_all(files.0).unwrap();
    }

    /// BOOT-002, BOOT-006: the greeter's program asks for the stages and the log.
    #[test]
    fn the_boot_is_told() {
        let files = files("boot");
        let status = files.0.join("boot-status");
        fs::write(&status, "{\"stage\":\"Network\",\"state\":\"done\"}\n").unwrap();
        let log = Arc::new(Log::default());
        log.push(stormdesk_proto::login::LogLine {
            time: 1,
            level: 6,
            source: "kernel".into(),
            text: "hello".into(),
        });
        let login = Login::new(files.clone(), Some(Boot::new(status, log)));
        let ask = |request: GreeterRequest, terminal| {
            let (mut greeter, mut daemon) = UnixStream::pair().unwrap();
            write_frame(&mut greeter, &request).unwrap();
            greeter.shutdown(std::net::Shutdown::Write).unwrap();
            assert_eq!(
                login.converse(&mut daemon, terminal).unwrap(),
                Outcome::Gone
            );
            read_frame::<_, LoginReply>(&mut greeter).unwrap()
        };
        let hello = || GreeterRequest::Hello {
            proto_version: PROTO_VERSION,
        };
        let ready = |reply| match reply {
            LoginReply::Stages {
                stages,
                login_ready,
            } => {
                assert_eq!(stages.len(), 2, "with the desktop: {stages:?}");
                login_ready
            }
            other => panic!("{other:?}"),
        };
        ask(hello(), 1);
        assert!(!ready(ask(GreeterRequest::Stages, 1)));
        ask(hello(), LOGIN_TAB);
        assert!(ready(ask(GreeterRequest::Stages, 1)));
        let LoginReply::Log { lines, next } = ask(GreeterRequest::Log { from: 0 }, 2) else {
            panic!("no log");
        };
        assert_eq!((lines[0].text.as_str(), next), ("hello", 1));
        fs::remove_dir_all(files.0).unwrap();
    }

    /// LOGIN-006: the conversation over the socket, as the greeter's user.
    #[test]
    fn a_conversation() {
        let files = files("conversation");
        let (uid, gid) = (Uid::current().as_raw(), Gid::current().as_raw());
        let (listener, path) = listen(&files.0.join("s"), uid, gid).unwrap();
        assert!(accept(&listener, uid).unwrap().is_none());
        let mut greeter = UnixStream::connect(&path).unwrap();
        let mut stream = accept(&listener, uid).unwrap().unwrap();
        // Another user's connection is closed.
        let _other = UnixStream::connect(&path).unwrap();
        assert!(accept(&listener, uid + 1).unwrap().is_none());

        let requests = [
            GreeterRequest::Hello {
                proto_version: PROTO_VERSION,
            },
            GreeterRequest::Login {
                name: "ann".into(),
                password: "storm desk".into(),
            },
        ];
        for r in &requests {
            write_frame(&mut greeter, r).unwrap();
        }
        let outcome = Login::new(files.clone(), None)
            .converse(&mut stream, 1)
            .unwrap();
        assert!(matches!(outcome, Outcome::LoggedIn(a) if a.name == "ann"));
        let LoginReply::Welcome { people, .. } = read_frame(&mut greeter).unwrap() else {
            panic!("no welcome");
        };
        assert_eq!(people.len(), 1);
        let reply: LoginReply = read_frame(&mut greeter).unwrap();
        assert_eq!(reply, LoginReply::Accepted);
        drop(greeter);
        assert_eq!(
            Login::new(files.clone(), None)
                .converse(&mut stream, 1)
                .unwrap(),
            Outcome::Gone
        );
        fs::remove_dir_all(files.0).unwrap();
    }
}
