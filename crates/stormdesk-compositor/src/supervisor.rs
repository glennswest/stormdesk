//! Shell supervision with backoff (COMP-009).
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use tracing::{info, warn};

/// Restart delays: 0.5 s, 1 s, 2 s, … capped at 10 s. Reset after the shell has stayed up
/// for `STABLE_AFTER`.
#[derive(Debug)]
pub struct Backoff {
    attempt: u32,
    last_start: Option<Instant>,
}

pub const STABLE_AFTER: Duration = Duration::from_secs(30);
pub const MAX_DELAY: Duration = Duration::from_secs(10);

impl Backoff {
    pub fn new() -> Self {
        Self {
            attempt: 0,
            last_start: None,
        }
    }

    pub fn started(&mut self, now: Instant) {
        self.last_start = Some(now);
    }

    /// Delay before the next restart after an exit at `now`.
    pub fn next_delay(&mut self, now: Instant) -> Duration {
        if self
            .last_start
            .is_some_and(|s| now.duration_since(s) >= STABLE_AFTER)
        {
            self.attempt = 0;
        }
        let ms = 500u64.saturating_mul(1 << self.attempt.min(16));
        self.attempt += 1;
        Duration::from_millis(ms).min(MAX_DELAY)
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

/// What [`ShellSupervisor::poll`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    /// A shell process started with this pid.
    Started(u32),
    /// The shell with this pid exited; the next start waits out the backoff delay.
    Exited(u32),
}

/// Launches the shell and starts it again when it exits, after the [`Backoff`] delay (COMP-009).
/// Dropping the supervisor stops the shell.
#[derive(Debug)]
pub struct ShellSupervisor {
    program: OsString,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    backoff: Backoff,
    child: Option<Child>,
    start_at: Option<Instant>,
}

impl ShellSupervisor {
    /// Supervise `program args…`, started with `env` added to the compositor's environment. The
    /// first start happens on the first [`poll`](Self::poll).
    pub fn new(
        program: impl Into<OsString>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
        env: impl IntoIterator<Item = (impl Into<OsString>, impl Into<OsString>)>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: env.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
            backoff: Backoff::new(),
            child: None,
            start_at: Some(Instant::now()),
        }
    }

    /// The running shell's pid.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Notice an exit, and start the shell when it is due at `now`.
    pub fn poll(&mut self, now: Instant) -> Vec<ShellEvent> {
        let mut events = Vec::new();
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return events,
                Ok(Some(status)) => {
                    let pid = child.id();
                    let delay = self.backoff.next_delay(now);
                    warn!(pid, %status, ?delay, "the shell exited; restarting it");
                    events.push(ShellEvent::Exited(pid));
                    self.child = None;
                    self.start_at = Some(now + delay);
                }
                Err(e) => {
                    warn!(%e, "checking on the shell");
                    return events;
                }
            }
        }
        if self.start_at.is_some_and(|t| now >= t) {
            self.start_at = None;
            match Command::new(&self.program)
                // Standard output is for whoever started the compositor, who reads one line of it.
                .stdout(std::io::stderr())
                .args(&self.args)
                .envs(self.env.iter().map(|(k, v)| (k, v)))
                // It was for this compositor, not for one that a user may start.
                .env_remove(stormdesk_proto::login::KEEP_ENV)
                .spawn()
            {
                Ok(child) => {
                    let pid = child.id();
                    info!(pid, program = ?self.program, "started the shell");
                    self.backoff.started(now);
                    self.child = Some(child);
                    events.push(ShellEvent::Started(pid));
                }
                Err(e) => {
                    let delay = self.backoff.next_delay(now);
                    warn!(%e, program = ?self.program, ?delay, "starting the shell");
                    self.start_at = Some(now + delay);
                }
            }
        }
        events
    }
}

impl Drop for ShellSupervisor {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Poll until the shell exits (it is `true`, so at once), and return when that was seen.
    fn wait_for_exit(s: &mut ShellSupervisor, pid: u32) -> Instant {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            let now = Instant::now();
            if s.poll(now) == [ShellEvent::Exited(pid)] {
                return now;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the shell did not exit");
    }

    #[test]
    fn comp_009_restarts_the_shell_with_backoff() {
        let none: [(&str, &str); 0] = [];
        let mut s = ShellSupervisor::new("true", Vec::<OsString>::new(), none);
        let t0 = Instant::now();
        let [ShellEvent::Started(first)] = s.poll(t0)[..] else {
            panic!("the shell did not start");
        };
        let exited = wait_for_exit(&mut s, first);
        assert_eq!(s.pid(), None);
        // Not before 0.5 s, then at once.
        assert!(s.poll(exited + Duration::from_millis(499)).is_empty());
        let [ShellEvent::Started(second)] = s.poll(exited + Duration::from_millis(500))[..] else {
            panic!("the shell was not restarted");
        };
        let exited = wait_for_exit(&mut s, second);
        // The second exit waits 1 s.
        assert!(s.poll(exited + Duration::from_millis(999)).is_empty());
        assert!(matches!(
            s.poll(exited + Duration::from_secs(1))[..],
            [ShellEvent::Started(_)]
        ));
    }

    #[test]
    fn a_shell_that_cannot_start_is_retried() {
        let none: [(&str, &str); 0] = [];
        let mut s =
            ShellSupervisor::new("/nonexistent/stormdesk-shell", Vec::<OsString>::new(), none);
        let t0 = Instant::now();
        assert!(s.poll(t0).is_empty());
        assert!(s.poll(t0 + Duration::from_millis(499)).is_empty());
        // Due again after the first backoff step; it fails again, quietly.
        assert!(s.poll(t0 + Duration::from_millis(500)).is_empty());
        assert_eq!(s.pid(), None);
    }

    #[test]
    fn dropping_the_supervisor_stops_the_shell() {
        let none: [(&str, &str); 0] = [];
        let mut s = ShellSupervisor::new("sleep", ["30"], none);
        let [ShellEvent::Started(pid)] = s.poll(Instant::now())[..] else {
            panic!("the shell did not start");
        };
        drop(s);
        // The process is gone: /proc has no entry for it once it has been reaped.
        assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
    }

    #[test]
    fn comp_009_sequence() {
        let mut b = Backoff::new();
        let t = Instant::now();
        b.started(t);
        let delays: Vec<_> = (0..6).map(|_| b.next_delay(t).as_millis()).collect();
        assert_eq!(delays, [500, 1000, 2000, 4000, 8000, 10000]);
    }

    #[test]
    fn resets_after_stable_run() {
        let mut b = Backoff::new();
        let t = Instant::now();
        b.started(t);
        b.next_delay(t);
        b.next_delay(t);
        b.started(t);
        assert_eq!(b.next_delay(t + STABLE_AFTER).as_millis(), 500);
    }
}
