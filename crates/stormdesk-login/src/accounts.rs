//! The local accounts: `passwd`, `shadow` and `group` files.

use stormdesk_proto::login::Person;

/// LOGIN-002: the user IDs of people.
const PEOPLE: std::ops::RangeInclusive<u32> = 1000..=59999;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub full_name: String,
    pub home: String,
    pub shell: String,
}

impl Account {
    /// Whether its shell lets anybody in.
    pub fn has_shell(&self) -> bool {
        let program = self.shell.rsplit('/').next().unwrap_or_default();
        !matches!(program, "nologin" | "false")
    }

    /// LOGIN-002: whether it is a person's, who can log in.
    pub fn is_person(&self) -> bool {
        PEOPLE.contains(&self.uid) && self.has_shell()
    }
}

/// The accounts of a `passwd` file. Lines that are not accounts are left out.
pub fn accounts(passwd: &str) -> Vec<Account> {
    passwd
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(':').collect();
            let [name, _, uid, gid, gecos, home, shell] = f[..] else {
                return None;
            };
            if name.is_empty() {
                return None;
            }
            Some(Account {
                name: name.into(),
                uid: uid.parse().ok()?,
                gid: gid.parse().ok()?,
                // The first of the comma-separated parts; `&` in it stands for the name.
                full_name: gecos
                    .split(',')
                    .next()
                    .unwrap_or_default()
                    .replace('&', name),
                home: home.into(),
                shell: if shell.is_empty() { "/bin/sh" } else { shell }.into(),
            })
        })
        .collect()
}

/// LOGIN-002: who the greeter lists, by the name shown.
pub fn people(accounts: &[Account]) -> Vec<Person> {
    let mut people: Vec<Person> = accounts
        .iter()
        .filter(|a| a.is_person())
        .map(|a| Person {
            name: a.name.clone(),
            full_name: a.full_name.clone(),
        })
        .collect();
    people.sort_by_key(|p| {
        let shown = if p.full_name.is_empty() {
            &p.name
        } else {
            &p.full_name
        };
        (shown.to_lowercase(), p.name.clone())
    });
    people
}

/// The groups that own the display and input devices. Whoever is at the display gets them for the
/// session, as nothing hands out the devices one by one (ADR-0012, ADR-0013).
const DEVICES: [&str; 2] = ["video", "input"];

/// LOGIN-007: the groups of `account`, its own first, from a `group` file, and the devices'.
pub fn groups(group: &str, account: &Account) -> Vec<u32> {
    let mut ids = vec![account.gid];
    for line in group.lines() {
        let f: Vec<&str> = line.split(':').collect();
        let [name, _, gid, members] = f[..] else {
            continue;
        };
        if let Ok(gid) = gid.parse()
            && (DEVICES.contains(&name) || members.split(',').any(|m| m == account.name))
            && !ids.contains(&gid)
        {
            ids.push(gid);
        }
    }
    ids
}

/// The password hash of `name` in a `shadow` file, unless the account has expired by `today`
/// (days since 1970-01-01).
pub fn password_hash<'a>(shadow: &'a str, name: &str, today: u64) -> Option<&'a str> {
    let line = shadow
        .lines()
        .find(|l| l.split(':').next() == Some(name) && !name.is_empty())?;
    let f: Vec<&str> = line.split(':').collect();
    match f.get(7).copied().unwrap_or_default() {
        "" => {}
        // A day that cannot be read keeps the account closed.
        day => {
            if day.parse::<u64>().ok()? <= today {
                return None;
            }
        }
    }
    f.get(1).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\n\
        daemon:x:2:2::/sbin:/sbin/nologin\n\
        zoe:x:1001:1001::/home/zoe:/bin/sh\n\
        ann:x:1000:1000:& Lee,Room 1:/home/ann:\n\
        off:x:1002:1002::/home/off:/bin/false\n\
        not an account\n";

    /// LOGIN-002-a.
    #[test]
    fn login_002_a_people_are_listed() {
        let names: Vec<String> = people(&accounts(PASSWD))
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["ann", "zoe"]);
        let ann = &accounts(PASSWD)[3];
        assert_eq!(
            (ann.full_name.as_str(), ann.shell.as_str()),
            ("ann Lee", "/bin/sh")
        );
    }

    #[test]
    fn login_007_groups() {
        let group =
            "wheel:x:10:zoe,ann\nann:x:1000:ann\naudio:x:63:joann\nvideo:x:39:\ninput:x:104:ann\n";
        assert_eq!(groups(group, &accounts(PASSWD)[3]), [1000, 10, 39, 104]);
    }

    #[test]
    fn login_003_b_expired() {
        let shadow = "ann:HASH:1::::::\nzoe:HASH:1:::::100:\nbad:HASH:1:::::x:\n";
        assert_eq!(password_hash(shadow, "ann", 100), Some("HASH"));
        assert_eq!(password_hash(shadow, "zoe", 99), Some("HASH"));
        assert_eq!(password_hash(shadow, "zoe", 100), None);
        assert_eq!(password_hash(shadow, "bad", 1), None);
        assert_eq!(password_hash(shadow, "bob", 1), None);
        assert_eq!(password_hash(shadow, "", 1), None);
    }
}
