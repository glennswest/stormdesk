//! Answering the greeter.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
use nix::unistd::{Gid, Uid, chown};
use stormdesk_proto::PROTO_VERSION;
use stormdesk_proto::ipc::{FrameError, read_frame, write_frame};
use stormdesk_proto::login::{GreeterRequest, LoginReply};
use tracing::{info, warn};

use crate::accounts::{self, Account};
use crate::auth;
use crate::lockout::Lockout;

/// How long the greeter may take over one message once it has begun.
const PATIENCE: Duration = Duration::from_secs(5);

/// Where the account files are; `/etc`, but in tests.
#[derive(Debug, Clone)]
pub struct Files(pub PathBuf);

impl Files {
    fn read(&self, name: &str) -> String {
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

#[derive(Debug)]
pub struct Login {
    files: Files,
    lockout: Lockout,
}

impl Login {
    pub fn new(files: Files) -> Self {
        Self {
            files,
            lockout: Lockout::default(),
        }
    }

    /// LOGIN-003 to LOGIN-005.
    fn check(&mut self, name: &str, password: &str, now: Instant) -> Result<Account, LoginReply> {
        let refused = |wait: Option<Duration>| LoginReply::Refused {
            wait_seconds: wait.map_or(0, |w| {
                u32::try_from(w.as_millis().div_ceil(1000)).unwrap_or(u32::MAX)
            }),
        };
        if let wait @ Some(_) = self.lockout.wait(name, now) {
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
                self.lockout.right(name);
                Ok(account)
            }
            _ => {
                self.lockout.wrong(name, now);
                // The name may be a password typed in the wrong field.
                warn!("a login was refused");
                Err(refused(self.lockout.wait(name, now)))
            }
        }
    }

    /// Talk with the greeter until somebody has logged in or it is gone.
    pub fn converse(&mut self, stream: &mut UnixStream) -> Result<Outcome, FrameError> {
        loop {
            let request = match read_frame(stream) {
                Ok(r) => r,
                Err(FrameError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(Outcome::Gone);
                }
                Err(e) => return Err(e),
            };
            let reply = match request {
                GreeterRequest::Hello { .. } => LoginReply::Welcome {
                    proto_version: PROTO_VERSION,
                    host: nix::unistd::gethostname()
                        .map(|h| h.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    people: accounts::people(&self.files.accounts()),
                },
                GreeterRequest::Login { name, password } => {
                    match self.check(&name, &password, Instant::now()) {
                        Ok(account) => {
                            info!(name = account.name, "logged in");
                            write_frame(stream, &LoginReply::Accepted)?;
                            return Ok(Outcome::LoggedIn(account));
                        }
                        Err(refused) => refused,
                    }
                }
                GreeterRequest::Restart => end_machine("reboot"),
                GreeterRequest::ShutDown => end_machine("poweroff"),
            };
            write_frame(stream, &reply)?;
        }
    }
}

/// LOGIN-010: the system's own command, so that it ends in its own order.
fn end_machine(command: &str) -> LoginReply {
    info!(command, "asked for by the greeter");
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
    crate::run::remove_runtime_dir(dir)?;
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
        let mut login = Login::new(files.clone());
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
        let outcome = Login::new(files.clone()).converse(&mut stream).unwrap();
        assert!(matches!(outcome, Outcome::LoggedIn(a) if a.name == "ann"));
        let LoginReply::Welcome { people, .. } = read_frame(&mut greeter).unwrap() else {
            panic!("no welcome");
        };
        assert_eq!(people.len(), 1);
        let reply: LoginReply = read_frame(&mut greeter).unwrap();
        assert_eq!(reply, LoginReply::Accepted);
        drop(greeter);
        assert_eq!(
            Login::new(files.clone()).converse(&mut stream).unwrap(),
            Outcome::Gone
        );
        fs::remove_dir_all(files.0).unwrap();
    }
}
