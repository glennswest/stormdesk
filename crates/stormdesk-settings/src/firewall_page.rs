//! The Firewall page (SET-016), over the firewall's own command: anyone may look, and `sudo` makes a
//! change, so this app has no rights of its own (#134). No file is edited.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;

use slint::{ComponentHandle as _, ModelRc, SharedString, VecModel};

use crate::ui::{FirewallNet, FirewallService, SettingsWindow};
use crate::users_page::as_administrator;

/// The zones a network can be put in here, and what they are called.
const ZONES: [(&str, &str); 4] = [
    ("public", "Public"),
    ("home", "Home"),
    ("work", "Work"),
    ("trusted", "Trusted"),
];

/// What can be let in, in plain words. The first ones are always offered.
const SERVICES: [(&str, &str); 11] = [
    ("ssh", "Remote login (SSH)"),
    ("samba", "File sharing"),
    ("mdns", "Finding printers and devices"),
    ("ipp", "Printer sharing"),
    ("rdp", "Remote desktop"),
    ("http", "Web server"),
    ("https", "Web server, encrypted"),
    ("dhcpv6-client", "Network addresses (DHCPv6)"),
    ("samba-client", "Finding shared files"),
    ("nfs", "File sharing (NFS)"),
    ("cockpit", "Administration from a browser"),
];
const OFFERED: usize = 5;

fn called<'a>(all: &'a [(&str, &str)], id: &'a str) -> &'a str {
    all.iter().find(|(i, _)| *i == id).map_or(id, |(_, n)| n)
}

/// What the page runs, and where the network interfaces are.
#[derive(Debug, Clone)]
pub struct System {
    /// The firewall's command.
    pub ask: Vec<OsString>,
    /// Gets the password on its standard input; the command to run comes after it.
    pub administrator: Vec<OsString>,
    pub interfaces: PathBuf,
}

impl Default for System {
    fn default() -> Self {
        Self {
            ask: vec!["firewall-cmd".into()],
            // -k: the password is always asked for.
            administrator: ["sudo", "-k", "-S", "--"].map(Into::into).into(),
            interfaces: "/sys/class/net".into(),
        }
    }
}

/// How the firewall is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Status {
    on: bool,
    /// It runs, but not with its configuration.
    failed: bool,
    /// Nothing is let through at all.
    panic: bool,
    /// Each network interface with its zone.
    nets: Vec<(String, String)>,
    /// The zone whose rules these are.
    zone: String,
    /// Whether the zone lets everything in.
    open: bool,
    services: Vec<String>,
    ports: Vec<String>,
    /// All of the zone, as the firewall writes it.
    rules: String,
}

/// The interfaces of each zone in use, from what the firewall lists.
fn active(text: &str) -> Vec<(String, String)> {
    let mut zone = "";
    let mut all = Vec::new();
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            zone = line.split_whitespace().next().unwrap_or_default();
        } else if let Some(names) = line.trim().strip_prefix("interfaces:") {
            let names = names.split_whitespace().filter(|n| *n != "lo");
            all.extend(names.map(|n| (n.to_owned(), zone.to_owned())));
        }
    }
    all
}

/// The words after `name:` in a zone's list.
fn listed(rules: &str, name: &str) -> Vec<String> {
    rules
        .lines()
        .find_map(|l| l.trim().strip_prefix(name)?.strip_prefix(':'))
        .map(|words| words.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Whether a port is one the firewall takes: `8080/tcp`, `6000-6010/udp`.
fn is_port(text: &str) -> bool {
    let Some((ports, "tcp" | "udp")) = text.split_once('/') else {
        return false;
    };
    let number = |t: &str| {
        let digits = t.bytes().all(|b| b.is_ascii_digit());
        t.parse::<u16>().ok().filter(|n| digits && *n > 0)
    };
    match ports.split_once('-') {
        None => number(ports).is_some(),
        Some((from, to)) => matches!((number(from), number(to)), (Some(f), Some(t)) if f < t),
    }
}

impl System {
    /// What the firewall answers to `args`, on both of its outputs.
    fn answer(&self, args: &[&str]) -> Result<(bool, String), String> {
        let (program, first) = self.ask.split_first().ok_or("there is no command")?;
        let out = Command::new(program)
            .args(first)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => "this system has no firewall to set.".to_owned(),
                _ => e.to_string(),
            })?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), text))
    }

    fn ask(&self, args: &[&str]) -> Result<String, String> {
        match self.answer(args)? {
            (true, text) => Ok(text),
            (false, text) => Err(text.trim().trim_start_matches("Error: ").to_owned()),
        }
    }

    /// The network hardware here.
    fn hardware(&self) -> Vec<String> {
        let mut all: Vec<String> = std::fs::read_dir(&self.interfaces)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join("device").exists())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        all.sort();
        all
    }

    /// How the firewall is, with the rules of `zone` if a network is in it, or else of the first network's.
    fn status(&self, zone: &str) -> Result<Status, String> {
        let (ok, state) = self.answer(&["--state"])?;
        let failed = state.contains("failed");
        if !ok && !failed {
            if state.contains("not running") {
                return Ok(Status::default());
            }
            return Err(state.trim().to_owned());
        }
        let default = self.ask(&["--get-default-zone"])?.trim().to_owned();
        let mut nets = active(&self.ask(&["--get-active-zones"])?);
        for name in self.hardware() {
            if !nets.iter().any(|(n, _)| *n == name) {
                nets.push((name, default.clone()));
            }
        }
        let zone = match nets.iter().find(|(_, z)| z == zone).or(nets.first()) {
            Some((_, z)) => z.clone(),
            None => default,
        };
        let rules = self.ask(&[&format!("--zone={zone}"), "--list-all"])?;
        Ok(Status {
            on: true,
            failed,
            // It says no with its exit code too.
            panic: self.answer(&["--query-panic"])?.1.trim() == "yes",
            nets,
            open: listed(&rules, "target") == ["ACCEPT"],
            services: listed(&rules, "services"),
            ports: listed(&rules, "ports"),
            zone,
            rules: rules.trim_end().to_owned(),
        })
    }

    /// Make a change, for now and for good.
    fn change(&self, change: &Change, password: &str) -> Result<(), String> {
        for (i, command) in change.commands().iter().enumerate() {
            let args: Vec<&str> = command.iter().map(String::as_str).collect();
            as_administrator(&self.administrator, &args, password).map_err(|why| {
                if i == 0 {
                    format!("Not changed: {why}")
                } else {
                    format!("Changed from the next start on, but not now: {why}")
                }
            })?;
        }
        Ok(())
    }
}

/// A change that waits for the password.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    Power(bool),
    Panic(bool),
    Net {
        name: String,
        zone: String,
    },
    Service {
        zone: String,
        name: String,
        on: bool,
    },
    Port {
        zone: String,
        port: String,
        on: bool,
    },
    Reset,
}

impl Change {
    /// The change a control of the page asks for: its kind, what it is about and the zone.
    fn of(kind: &str, what: &str, zone: &str, on: bool) -> Result<Self, String> {
        let (what, zone) = (what.trim().to_owned(), zone.to_owned());
        Ok(match kind {
            "power" => Self::Power(on),
            "panic" => Self::Panic(on),
            "net" => Self::Net { name: what, zone },
            "service" => Self::Service {
                zone,
                name: what,
                on,
            },
            "port" if is_port(&what) => Self::Port {
                zone,
                port: what,
                on,
            },
            "port" => return Err("A port is a number from 1 to 65535, or two as 6000-6010.".into()),
            "reset" => Self::Reset,
            _ => return Err(format!("There is no change called {kind}.")),
        })
    }

    /// What a person is asked, with what it exposes.
    fn question(&self) -> String {
        let zone = |z| called(&ZONES, z);
        match self {
            Self::Power(true) => "Turn the firewall on, now and at every start?".into(),
            Self::Power(false) => "Turn the firewall off, now and at every start? Everything on this \
                 computer that waits for connections can then be reached from every network it is on."
                .into(),
            Self::Panic(true) => {
                "Block all traffic? Nothing comes in or goes out until you undo it here.".into()
            }
            Self::Panic(false) => "Let traffic through again, by the rules of each network?".into(),
            Self::Net { name, zone: z } if z == "trusted" => {
                format!("Trust the network on {name}? Everything on it can then reach this computer.")
            }
            Self::Net { name, zone: z } => format!(
                "Treat the network on {name} as {}? It can then reach what {} networks may.",
                zone(z),
                zone(z)
            ),
            Self::Service { zone: z, name, on } => {
                let service = called(&SERVICES, name);
                if *on {
                    format!("Let {} networks reach this: {service}?", zone(z))
                } else {
                    format!("Stop {} networks from reaching this: {service}?", zone(z))
                }
            }
            Self::Port { zone: z, port, on } => {
                if *on {
                    format!("Let {} networks reach port {port}?", zone(z))
                } else {
                    format!("Stop {} networks from reaching port {port}?", zone(z))
                }
            }
            Self::Reset => "Put the firewall's defaults back? The zones, apps and ports that were \
                 changed on this computer are lost."
                .into(),
        }
    }

    /// The commands that make it. What stays comes first, so that a refusal leaves all as it was.
    fn commands(&self) -> Vec<Vec<String>> {
        let firewall = |args: &[String]| {
            let mut all = vec!["firewall-cmd".to_owned()];
            all.extend_from_slice(args);
            all
        };
        let both = |zone: &str, option: String| {
            let zone = format!("--zone={zone}");
            vec![
                firewall(&["--permanent".into(), zone.clone(), option.clone()]),
                firewall(&[zone, option]),
            ]
        };
        let verb = |on: &bool| if *on { "add" } else { "remove" };
        match self {
            Self::Power(on) => {
                let verb = if *on { "enable" } else { "disable" };
                vec![
                    ["systemctl", verb, "--now", "firewalld.service"]
                        .map(Into::into)
                        .into(),
                ]
            }
            Self::Panic(true) => vec![firewall(&["--panic-on".into()])],
            Self::Panic(false) => vec![firewall(&["--panic-off".into()])],
            Self::Net { name, zone } => both(zone, format!("--change-interface={name}")),
            Self::Service { zone, name, on } => {
                both(zone, format!("--{}-service={name}", verb(on)))
            }
            Self::Port { zone, port, on } => both(zone, format!("--{}-port={port}", verb(on))),
            Self::Reset => vec![firewall(&["--reset-to-defaults".into()])],
        }
    }
}

fn model<T: Clone + 'static>(rows: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from_iter(rows))
}

fn show(w: &SettingsWindow, status: Result<Status, String>) {
    let s = match status {
        Ok(s) => s,
        Err(why) => {
            w.set_firewall_there(false);
            w.set_firewall_status(format!("The firewall cannot be shown: {why}").into());
            return;
        }
    };
    w.set_firewall_there(true);
    w.set_firewall_on(s.on);
    w.set_firewall_panic(s.panic);
    w.set_firewall_state(
        match &s {
            Status { on: false, .. } => "Off: nothing is kept out",
            Status { panic: true, .. } => "All traffic is blocked",
            Status { failed: true, .. } => "On, but with an error in its configuration",
            _ => "On: this computer is protected",
        }
        .into(),
    );
    w.set_firewall_nets(model(s.nets.iter().map(|(name, zone)| FirewallNet {
        name: name.into(),
        zone: zone.into(),
        label: called(&ZONES, zone).into(),
    })));
    w.set_firewall_zone(s.zone.as_str().into());
    w.set_firewall_zone_label(called(&ZONES, &s.zone).into());
    w.set_firewall_open(s.open);
    let offered = SERVICES.iter().take(OFFERED).map(|(id, _)| *id);
    let more = s.services.iter().map(String::as_str);
    let more = more.filter(|n| !SERVICES.iter().take(OFFERED).any(|(id, _)| id == n));
    w.set_firewall_services(model(offered.chain(more).map(|id| FirewallService {
        name: id.into(),
        label: called(&SERVICES, id).into(),
        on: s.services.iter().any(|n| n == id),
    })));
    w.set_firewall_ports(model(s.ports.iter().map(SharedString::from)));
    w.set_firewall_rules(s.rules.into());
}

/// Make `change`, if any, on a thread of its own, and show how the firewall is then.
fn work(w: &SettingsWindow, system: &System, change: Option<(Change, SharedString)>) {
    w.set_firewall_busy(true);
    let (weak, system, zone) = (w.as_weak(), system.clone(), w.get_firewall_zone());
    let work = move || {
        let changed = change.map_or(Ok(()), |(c, password)| system.change(&c, &password));
        let now = system.status(&zone);
        // An error means the window is gone.
        let _ = weak.upgrade_in_event_loop(move |w| {
            w.set_firewall_status(changed.err().unwrap_or_default().into());
            show(&w, now);
            w.set_firewall_busy(false);
        });
    };
    let started = std::thread::Builder::new()
        .name("firewall".into())
        .spawn(work);
    if let Err(e) = started {
        w.set_firewall_status(e.to_string().into());
        w.set_firewall_busy(false);
    }
}

/// Fill the page when it opens, and make the changes that are asked for on it.
pub fn attach(w: &SettingsWindow, system: System) {
    w.set_firewall_zones(model(ZONES.map(|(id, label)| FirewallNet {
        name: SharedString::default(),
        zone: id.into(),
        label: label.into(),
    })));
    let (weak, s) = (w.as_weak(), system.clone());
    w.on_firewall_opened(move || {
        if let Some(w) = weak.upgrade() {
            work(&w, &s, None);
        }
    });
    let waiting: Rc<RefCell<Option<Change>>> = Rc::default();
    let (weak, asked) = (w.as_weak(), waiting.clone());
    w.on_firewall_asked(move |kind, what, zone, on| {
        let Some(w) = weak.upgrade() else {
            return;
        };
        match Change::of(&kind, &what, &zone, on) {
            Ok(change) => {
                w.set_firewall_status(SharedString::default());
                w.set_firewall_question(change.question().into());
                *asked.borrow_mut() = Some(change);
            }
            Err(why) => w.set_firewall_status(why.into()),
        }
    });
    let weak = w.as_weak();
    w.on_firewall_answered(move |password| {
        let change = waiting.borrow_mut().take();
        if let Some(w) = weak.upgrade() {
            w.set_firewall_question(SharedString::default());
            // Without a password it is not to be made.
            if let Some(change) = change.filter(|_| !password.is_empty()) {
                work(&w, &system, Some((change, password)));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A firewall that is on, whose changes are written to `log`; its password is "right".
    fn system(dir: &std::path::Path) -> System {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir.join("net/wlan0/device")).unwrap();
        std::fs::create_dir_all(dir.join("net/eth0/device")).unwrap();
        std::fs::create_dir_all(dir.join("net/lo")).unwrap();
        let ask = "case \"$*\" in\n\
            --state) echo running;;\n\
            --get-default-zone) echo public;;\n\
            --get-active-zones) printf 'home\\n  interfaces: wlan0\\npublic (default)\\n  interfaces: lo\\n';;\n\
            --query-panic) echo no; exit 1;;\n\
            '--zone=home --list-all') printf 'home (active)\\n  target: default\\n  services: ssh nfs\\n  ports: 8080/tcp\\n  source-ports: 1/udp\\n';;\n\
            '--zone=public --list-all') printf 'public\\n  target: default\\n  services: \\n  ports: \\n';;\n\
            *) echo \"Error: what is $*\" >&2; exit 2;; esac";
        let administrator = "read -r p; [ \"$p\" = right ] || { echo 'sudo: no' >&2; exit 1; }\n\
            log=$1; shift; echo \"$*\" >>\"$log\"\n\
            case \"$*\" in *9999*) echo 'Error: INVALID_PORT' >&2; exit 102;; esac";
        let sh = |script: &str| vec!["sh".into(), "-c".into(), script.into(), "sh".into()];
        let mut administrator: Vec<OsString> = sh(administrator);
        administrator.push(dir.join("log").into());
        System {
            ask: sh(ask),
            administrator,
            interfaces: dir.join("net"),
        }
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("sd-firewall-{name}-{}", std::process::id()))
    }

    /// SET-016-a.
    #[test]
    fn set_016_a_the_firewall_as_it_is() {
        let dir = scratch("status");
        let system = system(&dir);
        let s = system.status("").unwrap();
        assert!(s.on && !s.panic && !s.failed && !s.open);
        let net = |n: &str, z: &str| (n.to_owned(), z.to_owned());
        // The one in no zone of its own is in the default zone; the loopback is no network.
        assert_eq!(s.nets, [net("wlan0", "home"), net("eth0", "public")]);
        assert_eq!(s.zone, "home");
        assert_eq!(s.services, ["ssh", "nfs"]);
        assert_eq!(s.ports, ["8080/tcp"]);
        assert!(system.status("public").unwrap().services.is_empty());
        let off = System {
            ask: ["sh", "-c", "echo 'not running' >&2; exit 252"]
                .map(Into::into)
                .into(),
            ..system.clone()
        };
        assert_eq!(off.status("").unwrap(), Status::default());
        let none = System {
            ask: vec!["/nonexistent/firewall".into()],
            ..system
        };
        assert!(none.status("").unwrap_err().contains("no firewall"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// SET-016-b.
    #[test]
    fn set_016_b_a_change_is_for_now_and_for_good_and_takes_the_password() {
        let dir = scratch("change");
        let system = system(&dir);
        let log = || std::fs::read_to_string(dir.join("log")).unwrap_or_default();
        let samba = Change::of("service", "samba", "home", true).unwrap();
        let refused = system.change(&samba, "wrong").unwrap_err();
        assert!(
            refused.starts_with("Not changed: the password"),
            "{refused}"
        );
        assert_eq!(log(), "");
        system.change(&samba, "right").unwrap();
        assert_eq!(
            log(),
            "firewall-cmd --permanent --zone=home --add-service=samba\n\
             firewall-cmd --zone=home --add-service=samba\n"
        );
        let port = Change::of("port", "9999/tcp", "home", true).unwrap();
        let refused = system.change(&port, "right").unwrap_err();
        assert_eq!(refused, "Not changed: INVALID_PORT");
        assert_eq!(log().lines().count(), 3, "nothing after a refusal");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// SET-016-c.
    #[test]
    fn set_016_c_the_question_says_what_is_exposed() {
        let ask = |k: &str, what: &str, zone: &str, on| Change::of(k, what, zone, on).unwrap();
        let off = ask("power", "", "", false);
        assert!(
            off.question()
                .contains("can then be reached from every network")
        );
        assert_eq!(
            off.commands(),
            [["systemctl", "disable", "--now", "firewalld.service"]]
        );
        let samba = ask("service", "samba", "home", true).question();
        assert!(samba.contains("File sharing") && samba.contains("Home"));
        let trust = ask("net", "wlan0", "trusted", true);
        assert!(trust.question().contains("Everything on it"));
        assert_eq!(trust.commands()[1][2], "--change-interface=wlan0");
    }

    #[test]
    fn ports_are_checked() {
        for good in ["80/tcp", "65535/udp", "6000-6010/tcp"] {
            assert!(is_port(good), "{good}");
        }
        for bad in [
            "",
            "80",
            "0/tcp",
            "65536/tcp",
            "+80/tcp",
            "80/tcp x",
            "9-8/tcp",
            "a/udp",
        ] {
            assert!(!is_port(bad), "{bad}");
        }
    }
}
