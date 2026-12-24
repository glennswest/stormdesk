//! Greeter ↔ login daemon messages (ADR-0013), framed as in [`crate::ipc`]. The greeter asks one
//! thing at a time, and each request has one answer.

use serde::{Deserialize, Serialize};

/// The socket's path, in the greeter's environment.
pub const LOGIN_SOCKET_ENV: &str = "STORMDESK_LOGIN_SOCKET";

/// An account the greeter lists (LOGIN-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    /// The full name; empty when the account has none.
    pub full_name: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GreeterRequest {
    Hello { proto_version: u32 },
    Login { name: String, password: String },
    Restart,
    ShutDown,
}

// By hand, so that no log ever has a password in it.
impl std::fmt::Debug for GreeterRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hello { proto_version } => write!(f, "Hello({proto_version})"),
            Self::Login { name, .. } => write!(f, "Login({name:?})"),
            Self::Restart => f.write_str("Restart"),
            Self::ShutDown => f.write_str("ShutDown"),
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
