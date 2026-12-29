//! The Users page (SET-010): who is logged in without being asked. `sudo` makes the change, so this app
//! has no rights of its own (ADR-0019).

use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use slint::{ComponentHandle as _, ModelRc, SharedString, VecModel};
use stormdesk_login::{accounts, automatic};
use tracing::warn;

use crate::ui::{SettingsWindow, UserRow};

/// Where the accounts and the choice are, and what makes the change.
#[derive(Debug, Clone)]
pub struct System {
    pub passwd: PathBuf,
    pub conf: PathBuf,
    /// Whose the file has to be.
    pub owner: u32,
    /// The command that gets the password on its standard input; `--automatic NAME` comes after it.
    pub change: Vec<OsString>,
}

impl Default for System {
    fn default() -> Self {
        // -k: the password is always asked for. Nothing is said for a prompt.
        let change = ["sudo", "-k", "-S", "--", "/usr/bin/stormdesk-login"];
        Self {
            passwd: "/etc/passwd".into(),
            conf: automatic::FILE.into(),
            owner: 0,
            change: change.map(Into::into).into(),
        }
    }
}

fn rows(system: &System) -> Vec<UserRow> {
    let passwd = std::fs::read_to_string(&system.passwd).unwrap_or_default();
    let on = automatic::read(&system.conf, system.owner)
        .inspect_err(|e| warn!(%e, "reading the automatic login"))
        .ok()
        .and_then(|conf| automatic::user(&conf));
    accounts::people(&accounts::accounts(&passwd))
        .into_iter()
        .map(|p| UserRow {
            automatic: on.as_ref() == Some(&p.name),
            full_name: if p.full_name.is_empty() {
                p.name.clone()
            } else {
                p.full_name
            }
            .into(),
            name: p.name.into(),
        })
        .collect()
}

fn show(w: &SettingsWindow, system: &System) {
    w.set_users(ModelRc::new(VecModel::from(rows(system))));
}

/// Run the change, with `password`. The error is what the page says.
fn change(command: &[OsString], who: &str, password: &str) -> Result<(), String> {
    as_administrator(command, &["--automatic", who], password)
}

/// Run `command`, which asks for `password`, with `args` after it. The error is what a page says.
pub fn as_administrator(command: &[OsString], args: &[&str], password: &str) -> Result<(), String> {
    let (program, first) = command.split_first().ok_or("nothing makes the change")?;
    let failed = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => "this system has no sudo.".to_owned(),
        _ => e.to_string(),
    };
    let mut child = Command::new(program)
        .args(first)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let Some(mut input) = child.stdin.take() {
        // An error means that it ended without asking; its answer says why.
        let _ = input.write_all(format!("{password}\n").as_bytes());
    }
    let out = child.wait_with_output().map_err(failed)?;
    if out.status.success() {
        return Ok(());
    }
    // What the command itself says, which may follow sudo's prompt on its line; what sudo says is not for a
    // person at a page.
    let text = String::from_utf8_lossy(&out.stderr);
    Err(text
        .lines()
        .find_map(|l| {
            let own = l.split_once("Error: ").map(|(_, why)| why);
            own.or_else(|| l.find("Failed to ").map(|at| &l[at..]))
        })
        .map_or_else(
            || "the password is wrong, or you may not administer this computer.".into(),
            str::to_owned,
        ))
}

/// Fill the page, and make the changes that are asked for on it.
pub fn attach(w: &SettingsWindow, system: System) {
    show(w, &system);
    let weak = w.as_weak();
    w.on_automatic_login(move |name: SharedString, on, password| {
        let (weak, failed, system) = (weak.clone(), weak.clone(), system.clone());
        let work = move || {
            let who = if on { name.as_str() } else { "off" };
            let result = change(&system.change, who, &password);
            // An error means the window is gone.
            let _ = weak.upgrade_in_event_loop(move |w| {
                w.set_users_status(match result {
                    Ok(()) => SharedString::default(),
                    Err(why) => format!("Not changed: {why}").into(),
                });
                show(&w, &system);
                w.set_users_busy(false);
            });
        };
        let started = std::thread::Builder::new()
            .name("automatic-login".into())
            .spawn(work);
        if let (Err(e), Some(w)) = (started, failed.upgrade()) {
            w.set_users_status(format!("Not changed: {e}").into());
            w.set_users_busy(false);
        }
    });
}

/// A system for tests in `dir`: its password is "right".
#[cfg(test)]
pub fn test_system(dir: &std::path::Path) -> System {
    use std::os::unix::fs::MetadataExt as _;

    std::fs::create_dir_all(dir).unwrap();
    let (passwd, conf) = (dir.join("passwd"), dir.join("login.conf"));
    std::fs::write(
        &passwd,
        "root:x:0:0::/root:/bin/sh\nann:x:1000:1000:Ann Lee:/home/ann:/bin/sh\n\
         bob:x:1001:1001::/home/bob:/bin/sh\n",
    )
    .unwrap();
    let script = "read -r p; [ \"$p\" = right ] || { echo 'sudo: no' >&2; exit 1; }\n\
                  [ \"$3\" != bob ] || { echo '[sudo] Password: Error: not bob' >&2; exit 1; }\n\
                  e=true; [ \"$3\" != off ] || e=false\n\
                  printf '[daemon]\\nAutomaticLoginEnable=%s\\nAutomaticLogin=%s\\n' $e \"$3\" >\"$1\"";
    System {
        owner: std::fs::metadata(&passwd).unwrap().uid(),
        change: vec![
            "sh".into(),
            "-c".into(),
            script.into(),
            "sh".into(),
            conf.clone().into(),
        ],
        passwd,
        conf,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SET-010-a.
    #[test]
    fn set_010_a_only_with_the_password() {
        let dir = std::env::temp_dir().join(format!("stormdesk-users-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let system = test_system(&dir);
        let on = || {
            let all = rows(&system);
            assert_eq!(all.len(), 2, "the people");
            all.into_iter().find(|r| r.automatic).map(|r| r.name)
        };
        assert_eq!(on(), None);
        let refused = change(&system.change, "ann", "wrong").unwrap_err();
        assert!(refused.starts_with("the password is wrong"), "{refused}");
        assert_eq!(on(), None);
        change(&system.change, "ann", "right").unwrap();
        assert_eq!(on().as_deref(), Some("ann"));
        assert_eq!(
            change(&system.change, "bob", "right").unwrap_err(),
            "not bob"
        );
        assert_eq!(on().as_deref(), Some("ann"));
        change(&system.change, "off", "right").unwrap();
        assert_eq!(on(), None);
        let none = ["/nonexistent/sudo".into()];
        assert_eq!(
            change(&none, "ann", "right").unwrap_err(),
            "this system has no sudo."
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
