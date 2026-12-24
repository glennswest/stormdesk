//! SESS-002: the session's services as units of the user's systemd (`data/systemd/user`). It
//! starts them again when they fail and keeps their logs apart. The compositor is not one of them:
//! it needs the terminal and the login session that `stormdesk-session` itself is in.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const SETTINGSD: &str = "stormdesk-settingsd.service";
/// notifyd, and `graphical-session.target` for other packages' services.
pub const SESSION: &str = "stormdesk-session.target";

#[derive(Debug)]
pub struct Units {
    systemctl: PathBuf,
}

impl Units {
    pub fn new(systemctl: PathBuf) -> Self {
        Self { systemctl }
    }

    fn run<A: AsRef<OsStr>>(
        &self,
        verb: &str,
        args: impl IntoIterator<Item = A>,
        env: &[(OsString, OsString)],
    ) -> io::Result<()> {
        let status = Command::new(&self.systemctl)
            .args(["--user", verb])
            .args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "systemctl --user {verb}: {status}"
            )))
        }
    }

    /// Start `unit` and wait until it is up. A failure of an earlier session does not count.
    pub fn start(&self, unit: &str) -> io::Result<()> {
        let _ = self.run("reset-failed", [unit], &[]);
        self.run("start", [unit], &[])
    }

    pub fn stop(&self, unit: &str) -> io::Result<()> {
        self.run("stop", [unit], &[])
    }

    /// SESS-003: units get `env`.
    pub fn import(&self, env: &[(OsString, OsString)]) -> io::Result<()> {
        self.run("import-environment", env.iter().map(|(k, _)| k), env)
    }

    pub fn forget(&self, env: &[(OsString, OsString)]) -> io::Result<()> {
        self.run("unset-environment", env.iter().map(|(k, _)| k), &[])
    }
}
