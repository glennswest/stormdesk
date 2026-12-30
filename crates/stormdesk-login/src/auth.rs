//! LOGIN-003, LOGIN-004: whether a password is an account's.

use std::io::{self, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};

use sha_crypt::ShaCrypt;
use yescrypt::{PasswordVerifier as _, Yescrypt};

/// The PAM service of a login with a password (ADR-0020).
pub const PAM_SERVICE: &str = "stormdesk";
/// Asked about in PAM in place of a name that cannot log in. No account can have it.
const NO_NAME: &str = "nobody:here";
/// How the system's `pam-session --check` ends when the password is right and has to be changed first.
const HAS_TO_CHANGE: i32 = 78;

/// What came of asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Right,
    Wrong,
    /// It is right, and has to be changed before a login (LOGIN-016).
    HasToChange,
}

/// LOGIN-016: ask PAM, by `program` in a process of its own, whether `name` may log in on `terminal` with
/// `password`. `None` stands for an account that does not exist or cannot log in, and is as slow.
pub fn ask_pam(
    program: &Path,
    name: Option<&str>,
    password: &str,
    terminal: u8,
) -> io::Result<Answer> {
    let mut child = Command::new(program)
        .args(["--check", PAM_SERVICE, name.unwrap_or(NO_NAME)])
        .arg(format!("tty{terminal}"))
        .env_clear()
        .env("PATH", crate::run::PATH)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // One that ends without reading it says why by how it ended.
        let _ = stdin
            .write_all(password.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"));
    }
    let code = child.wait()?.code();
    Ok(match code {
        Some(0) if name.is_some() => Answer::Right,
        Some(HAS_TO_CHANGE) if name.is_some() => Answer::HasToChange,
        _ => Answer::Wrong,
    })
}

/// Checked when there is no hash to check, so that an unknown name takes as long as a wrong
/// password. Nobody's account has it.
const NOBODY: &str = "$y$j9T$saltsaltsaltsalt$lb0qItr0rR3ENdIkYp2k93v0a7TdGkOB2LBh7ml4MBD";

/// Whether `password` is the one `hash` was made from. `None` stands for an account that does not
/// exist or cannot log in, and is as slow.
pub fn is_right(password: &str, hash: Option<&str>) -> bool {
    let usable = hash.filter(|h| ["$y$", "$6$", "$5$"].iter().any(|id| h.starts_with(id)));
    let right = matches(password, usable.unwrap_or(NOBODY));
    usable.is_some() && right
}

fn matches(password: &str, hash: &str) -> bool {
    let password = password.as_bytes();
    if hash.starts_with("$y$") {
        Yescrypt::default().verify_password(password, hash).is_ok()
    } else {
        ShaCrypt::default().verify_password(password, hash).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made with the system's `crypt(3)` from `storm desk`.
    const HASHES: [&str; 4] = [
        NOBODY,
        "$6$saltstring$PVYFhgSwikjh/62IaEhZMC74zKR/yfdDq8qPS0qqDr7JYfIR1WhcejWDPRK6jjuXOXb6nhMb75pbL0COxWGEN0",
        "$5$saltstring$S3qFFCP1Q6QRbfC2vhlxUheOD.oW7cbn/IHRtyQQmP6",
        "$6$rounds=5000$saltstring$PVYFhgSwikjh/62IaEhZMC74zKR/yfdDq8qPS0qqDr7JYfIR1WhcejWDPRK6jjuXOXb6nhMb75pbL0COxWGEN0",
    ];

    /// LOGIN-003-a.
    #[test]
    fn login_003_a_hashes_of_crypt() {
        for hash in HASHES {
            assert!(is_right("storm desk", Some(hash)), "{hash}");
            for wrong in ["", "Storm desk", "storm desk "] {
                assert!(!is_right(wrong, Some(hash)), "{wrong:?} for {hash}");
            }
        }
    }

    /// LOGIN-003-b.
    #[test]
    fn login_003_b_no_way_in() {
        for hash in HASHES {
            assert!(!is_right("storm desk", Some(&format!("!{hash}"))));
        }
        for hash in ["", "!", "*", "$y$", "$6$x", "$1$salt$hash", "storm desk"] {
            assert!(!is_right("storm desk", Some(hash)), "{hash:?}");
            assert!(!is_right("", Some(hash)), "{hash:?}");
        }
        // The hash that stands in for a missing one lets nobody in.
        assert!(!is_right("storm desk", None));
    }
}
