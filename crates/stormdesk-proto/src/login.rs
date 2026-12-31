//! Greeter ↔ login daemon messages (ADR-0013), framed as in [`crate::ipc`]. The greeter asks one
//! thing at a time, and each request has one answer.

use serde::{Deserialize, Serialize};

/// The socket's path, in the greeter's environment.
pub const LOGIN_SOCKET_ENV: &str = "STORMDESK_LOGIN_SOCKET";

/// The abstract socket on which `stormdesk-early` is asked for the display (BOOT-010): it answers
/// with one byte once another program can have it.
pub const EARLY_SOCKET: &str = "stormdesk-early";
/// In the compositor's environment where the display shows something that is to stay until the
/// compositor has a picture itself (BOOT-010): [`KEEP_TO_WINDOW`] or [`KEEP_TO_FRAME`].
pub const KEEP_ENV: &str = "STORMDESK_KEEP_DISPLAY";
/// Until a window fills an output.
pub const KEEP_TO_WINDOW: &str = "window";
/// Until the first frame, which has the desktop's background at least.
pub const KEEP_TO_FRAME: &str = "frame";

/// Set to `1` in the greeter's environment where the display has tabs (BOOT-001). Which one it is
/// on is in `XDG_VTNR`.
pub const TABS_ENV: &str = "STORMDESK_TABS";
/// The tabs' virtual terminals; those after [`LOGIN_TAB`] up to [`LAST_TAB`] are logins too.
pub const BOOT_TAB: u8 = 1;
pub const LOG_TAB: u8 = 2;
pub const LOGIN_TAB: u8 = 3;
pub const LAST_TAB: u8 = 6;

/// How far a stage of the boot is (BOOT-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Progress {
    Waiting,
    Working,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    pub name: String,
    pub progress: Progress,
    /// Why it failed; empty otherwise.
    pub reason: String,
}

/// A line of the log (BOOT-006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// Milliseconds since the start of the machine.
    pub time: u64,
    /// syslog's severity: 0 is the worst, 7 is for debugging.
    pub level: u8,
    /// Who said it.
    pub source: String,
    pub text: String,
}

/// An account the greeter lists (LOGIN-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    /// The full name; empty when the account has none.
    pub full_name: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GreeterRequest {
    Hello {
        proto_version: u32,
    },
    Login {
        name: String,
        password: String,
    },
    Restart,
    ShutDown,
    /// How far the boot is.
    Stages,
    /// The log's lines from number `from` on.
    Log {
        from: u64,
    },
}

// By hand, so that no log ever has a password in it.
impl std::fmt::Debug for GreeterRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hello { proto_version } => write!(f, "Hello({proto_version})"),
            Self::Login { name, .. } => write!(f, "Login({name:?})"),
            Self::Restart => f.write_str("Restart"),
            Self::ShutDown => f.write_str("ShutDown"),
            Self::Stages => f.write_str("Stages"),
            Self::Log { from } => write!(f, "Log({from})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoginReply {
    Welcome {
        proto_version: u32,
        host: String,
        people: Vec<Person>,
    },
    /// The session starts once the greeter has gone.
    Accepted,
    /// LOGIN-004: no reason given. With `wait_seconds`, the name is refused that long.
    Refused {
        wait_seconds: u32,
    },
    /// Restarting or shutting down has begun.
    Ending,
    Failed {
        message: String,
    },
    Stages {
        stages: Vec<Stage>,
        /// The first login can be shown.
        login_ready: bool,
    },
    /// Some of the lines asked for; the next has the number `next`.
    Log {
        lines: Vec<LogLine>,
        next: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_not_logged() {
        let r = GreeterRequest::Login {
            name: "ann".into(),
            password: "secret".into(),
        };
        assert_eq!(format!("{r:?}"), "Login(\"ann\")");
    }
}
