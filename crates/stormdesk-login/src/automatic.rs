//! Who is logged in without being asked: `login.conf` (LOGIN-013 to LOGIN-015, ADR-0019).

use std::fs::{self, DirBuilder, File};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

use nix::fcntl::OFlag;

use crate::accounts::{self, Account};

pub const FILE: &str = "/etc/stormdesk/login.conf";

/// What a new file says about itself. No package has the file: an upgrade would put the package's in its
/// place where the package manager does not keep changed ones.
const ABOUT: &str = "\
# The login of stormdesk. A user named here has the desktop when this computer starts, without a password.
# Settings, Users changes it, and so does: stormdesk-login --automatic NAME (or: off)
";

const SECTION: &str = "[daemon]";
const ENABLE: &str = "AutomaticLoginEnable";
const NAME: &str = "AutomaticLogin";

/// The section headed by `line`, if it heads one.
fn head(line: &str) -> Option<&str> {
    let line = line.trim();
    (line.starts_with('[') && line.ends_with(']')).then_some(line)
}

/// The key and value of `line`. A comment has none.
fn entry(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with(['#', ';']) {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

/// The user that this `login.conf` logs in, if any. The last of two lines for a key counts.
pub fn user(conf: &str) -> Option<String> {
    let (mut inside, mut enabled, mut name) = (false, false, "");
    for line in conf.lines() {
        if let Some(section) = head(line) {
            inside = section == SECTION;
        } else if let Some((key, value)) = entry(line).filter(|_| inside) {
            match key {
                ENABLE => enabled = value.eq_ignore_ascii_case("true") || value == "1",
                NAME => name = value,
                _ => {}
            }
        }
    }
    (enabled && !name.is_empty()).then(|| name.into())
}

/// `conf` with the automatic login of `name`, or without one. All else in it stays.
pub fn with_user(conf: &str, name: Option<&str>) -> String {
    let mut lines = vec![format!("{ENABLE}={}", name.is_some())];
    lines.extend(name.map(|n| format!("{NAME}={n}")));
    let (mut out, mut inside, mut written) = (Vec::new(), false, false);
    for line in conf.lines() {
        if let Some(section) = head(line) {
            inside = section == SECTION;
            out.push(line.to_owned());
            if inside && !written {
                written = true;
                out.append(&mut lines);
            }
        } else if !(inside && entry(line).is_some_and(|(k, _)| k == ENABLE || k == NAME)) {
            out.push(line.to_owned());
        }
    }
    if !written {
        out.push(SECTION.into());
        out.append(&mut lines);
    }
    out.join("\n") + "\n"
}

/// The text of the file at `path`: empty where there is none. It has to be `owner`'s, and nobody else's
/// to write.
pub fn read(path: &Path, owner: u32) -> io::Result<String> {
    let mut file = match File::options()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
    };
    let m = file.metadata()?;
    if !m.is_file() || m.uid() != owner || m.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "somebody other than root can change it",
        ));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// LOGIN-015: change who is logged in, for a file of `owner`'s.
pub fn set(path: &Path, owner: u32, name: Option<&str>) -> io::Result<()> {
    let mut text = read(path, owner)?;
    if text.is_empty() {
        text = ABOUT.into();
    }
    let text = with_user(&text, name);
    let dir = path.parent().unwrap_or(Path::new("/"));
    DirBuilder::new().recursive(true).mode(0o755).create(dir)?;
    let new = path.with_extension(format!("conf.{}", std::process::id()));
    let written = (|| {
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&new)?;
        // Whatever the umask of who called is.
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, path)?;
        File::open(dir)?.sync_all()
    })();
    if written.is_err() {
        // The first error is the one to tell.
        let _ = fs::remove_file(&new);
    }
    written
}

/// LOGIN-013: who is logged in now that the machine has started. An account that is not there yet may be
/// on its way, so the files are read again for as long as `wait` says yes.
pub fn choose(
    conf: impl Fn() -> io::Result<String>,
    passwd: impl Fn() -> String,
    mut wait: impl FnMut() -> bool,
) -> Result<Option<Account>, String> {
    loop {
        let text = conf().map_err(|e| format!("reading {FILE}: {e}"))?;
        let Some(name) = user(&text) else {
            return Ok(None);
        };
        let passwd = passwd();
        if let Some(account) = account(&passwd, &name) {
            return Ok(Some(account));
        }
        if accounts::accounts(&passwd).iter().any(|a| a.name == name) {
            return Err(format!("{name} is not a user who can log in"));
        }
        if !wait() {
            return Err(format!("there is no user {name}"));
        }
    }
}

/// LOGIN-014: the account `name` in a `passwd` file, if it is one that may be logged in so.
pub fn account(passwd: &str, name: &str) -> Option<Account> {
    accounts::accounts(passwd)
        .into_iter()
        .find(|a| a.name == name)
        .filter(Account::is_person)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn login_013_who_it_is() {
        let ann = "[daemon]\nAutomaticLoginEnable=true\nAutomaticLogin=ann\n";
        assert_eq!(user(ann).as_deref(), Some("ann"));
        assert_eq!(
            user(" [daemon] \n AutomaticLoginEnable = True\nAutomaticLogin = ann \n").as_deref(),
            Some("ann")
        );
        for none in [
            "",
            "AutomaticLoginEnable=true\nAutomaticLogin=ann\n",
            "[other]\nAutomaticLoginEnable=true\nAutomaticLogin=ann\n",
            "[daemon]\nAutomaticLoginEnable=false\nAutomaticLogin=ann\n",
            "[daemon]\nAutomaticLogin=ann\n",
            "[daemon]\nAutomaticLoginEnable=true\nAutomaticLogin=\n",
            "[daemon]\nAutomaticLoginEnable=true\n#AutomaticLogin=ann\n",
        ] {
            assert_eq!(user(none), None, "{none}");
        }
    }

    #[test]
    fn login_014_a_who_it_may_be() {
        let passwd = "root:x:0:0::/root:/bin/sh\nann:x:1000:1000::/home/ann:/bin/sh\n\
                      off:x:1001:1001::/:/sbin/nologin\nd:x:99:99::/:/bin/sh\n";
        assert_eq!(account(passwd, "ann").map(|a| a.uid), Some(1000));
        for name in ["root", "off", "d", "bob", ""] {
            assert_eq!(account(passwd, name), None, "{name}");
        }
    }

    #[test]
    fn login_014_an_account_that_comes_later() {
        let conf =
            |name: &str| format!("[daemon]\nAutomaticLoginEnable=true\nAutomaticLogin={name}\n");
        let looks = std::cell::Cell::new(0);
        let passwd = || {
            looks.set(looks.get() + 1);
            let ann = "ann:x:1000:1000::/home/ann:/bin/sh\n";
            format!(
                "root:x:0:0::/root:/bin/sh\n{}",
                if looks.get() > 2 { ann } else { "" }
            )
        };
        let found = choose(|| Ok(conf("ann")), passwd, || true).unwrap();
        assert_eq!((found.map(|a| a.uid), looks.get()), (Some(1000), 3));
        // root is there, and is not waited for.
        assert!(choose(|| Ok(conf("root")), passwd, || panic!("waited")).is_err());
        assert!(choose(|| Ok(conf("bob")), passwd, || false).is_err());
        assert_eq!(
            choose(|| Ok(String::new()), passwd, || panic!("waited")),
            Ok(None)
        );
        assert!(choose(|| Err(io::Error::other("no")), passwd, || panic!("waited")).is_err());
    }

    #[test]
    fn login_015_a_the_rest_stays() {
        let dir = std::env::temp_dir().join(format!("stormdesk-automatic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("etc/login.conf");
        let me = nix::unistd::Uid::effective().as_raw();
        let now = || user(&read(&path, me).unwrap());
        set(&path, me, Some("ann")).unwrap();
        assert_eq!(now().as_deref(), Some("ann"));
        let new = format!("{ABOUT}[daemon]\nAutomaticLoginEnable=true\nAutomaticLogin=ann\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), new);
        let text = "# ours\n[daemon]\n#AutomaticLogin=\nOther=1\nAutomaticLogin=old\n\n[x]\n\
                    AutomaticLogin=y\n";
        fs::write(&path, text).unwrap();
        set(&path, me, Some("ann")).unwrap();
        set(&path, me, Some("bob")).unwrap();
        assert_eq!(now().as_deref(), Some("bob"));
        set(&path, me, None).unwrap();
        assert_eq!(now(), None);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# ours\n[daemon]\nAutomaticLoginEnable=false\n#AutomaticLogin=\nOther=1\n\n[x]\n\
             AutomaticLogin=y\n"
        );
        assert_eq!(fs::read_dir(dir.join("etc")).unwrap().count(), 1);
        // LOGIN-014-a: one that others can write says nothing, and is not made to count.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(read(&path, me).is_err());
        assert!(set(&path, me, Some("ann")).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read(&path, me + 1).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
