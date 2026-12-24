//! Display and input devices without udev (ADR-0012): what there is, from `/sys`, and what comes
//! and goes, from the kernel's own messages (a netlink socket).
//!
//! The kernel announces a device before udev, where it runs, has given it its owner. So a device
//! that may not be opened yet is not an error here: who opens it tries again for a while
//! ([`Retry`]).
//!
//! udev, or StormKernel's device manager in its place, repeats each message once it has done that, to
//! listeners of its own; those are heard too.
//!
//! What only udev's rules know about a device (the seat it was given to, the output it belongs to)
//! is read from udev's records where there are any ([`Properties`]).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType};
use tracing::warn;

/// The kinds of device the compositor uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A display device: `/dev/dri/cardN`.
    Display,
    /// An input device: `/dev/input/eventN`.
    Input,
}

/// A device: its number, as the kernel knows it, and its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub kind: Kind,
    pub id: u64,
    pub path: PathBuf,
}

/// What happened to a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceEvent {
    Added(Device),
    /// Something about it is different: a display device's monitors.
    Changed(Device),
    Removed(Device),
    /// Messages were lost: look at what there is again.
    Lost,
}

impl Kind {
    fn class(self) -> &'static str {
        match self {
            Kind::Display => "drm",
            Kind::Input => "input",
        }
    }

    /// The kind of the device called `name` below `/dev`.
    fn of(name: &str) -> Option<Self> {
        let numbered = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        if name.strip_prefix("dri/card").is_some_and(numbered) {
            Some(Kind::Display)
        } else if name.strip_prefix("input/event").is_some_and(numbered) {
            Some(Kind::Input)
        } else {
            None
        }
    }
}

/// The device a `uevent` text (`KEY=value` lines or records) describes, if it is one of ours.
fn described<'a>(fields: impl Iterator<Item = &'a str>) -> Option<Device> {
    let (mut name, mut major, mut minor) = (None, None, None);
    for field in fields {
        match field.split_once('=') {
            Some(("DEVNAME", v)) => name = Some(v.strip_prefix("/dev/").unwrap_or(v)),
            Some(("MAJOR", v)) => major = v.parse().ok(),
            Some(("MINOR", v)) => minor = v.parse().ok(),
            _ => {}
        }
    }
    let name = name?;
    Some(Device {
        kind: Kind::of(name)?,
        id: rustix::fs::makedev(major?, minor?),
        path: Path::new("/dev").join(name),
    })
}

/// The devices of `kind` there are, by the number in their name.
pub fn present(kind: Kind) -> Vec<Device> {
    present_in(Path::new("/sys/class"), kind)
}

fn present_in(classes: &Path, kind: Kind) -> Vec<Device> {
    let class = classes.join(kind.class());
    let entries = match std::fs::read_dir(&class) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            warn!(path = %class.display(), %e, "devices not listed");
            return Vec::new();
        }
    };
    let mut found: Vec<Device> = entries
        .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path().join("uevent")).ok())
        .filter_map(|text| described(text.lines()))
        .filter(|d| d.kind == kind)
        .collect();
    found.sort_by_key(|d| d.id);
    found
}

/// The kernel's messages about devices.
#[derive(Debug)]
pub struct Monitor {
    socket: OwnedFd,
}

impl Monitor {
    /// Hear about devices from now on.
    pub fn new() -> std::io::Result<Self> {
        let socket = rustix::net::socket_with(
            AddressFamily::NETLINK,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            Some(netlink::KOBJECT_UEVENT),
        )?;
        // Group 1 is the kernel's own messages, group 2 udev's.
        rustix::net::bind(&socket, &SocketAddrNetlink::new(0, 1 | 2))?;
        Ok(Self { socket })
    }

    /// Readable while there are events ([`Monitor::next`]).
    pub fn poll_fd(&self) -> std::io::Result<OwnedFd> {
        self.socket.as_fd().try_clone_to_owned()
    }

    /// The next event about a device of ours, if one arrived.
    pub fn next(&self) -> Option<DeviceEvent> {
        // The kernel's messages are at most 2 KiB of fields and a path.
        let mut buf = [0u8; 8192];
        loop {
            match rustix::net::recvfrom(&self.socket, &mut buf[..], RecvFlags::empty()) {
                Ok((len, _, from)) => {
                    let sender = from.and_then(|a| SocketAddrNetlink::try_from(a).ok());
                    // The kernel is process 0. It lets only administrators send to such a socket,
                    // and theirs are believed in udev's form alone.
                    let event = match sender {
                        Some(s) if s.pid() == 0 => {
                            parse(&buf[..len]).or_else(|| parse_udev(&buf[..len]))
                        }
                        Some(_) => parse_udev(&buf[..len]),
                        None => None,
                    };
                    if let Some(event) = event {
                        return Some(event);
                    }
                }
                Err(Errno::INTR) => {}
                Err(Errno::NOBUFS) => return Some(DeviceEvent::Lost),
                Err(Errno::AGAIN) => return None,
                Err(e) => {
                    warn!(%e, "reading device messages");
                    return None;
                }
            }
        }
    }
}

/// A kernel message: `action@path`, then `KEY=value` fields, each ended by a NUL.
fn parse(message: &[u8]) -> Option<DeviceEvent> {
    let text = std::str::from_utf8(message).ok()?;
    let mut fields = text.split('\0');
    let (action, _) = fields.next()?.split_once('@')?;
    happened(action, described(fields)?)
}

/// udev's form of a message: a header, which says where the `KEY=value` fields are, `ACTION` among
/// them, each ended by a NUL.
fn parse_udev(message: &[u8]) -> Option<DeviceEvent> {
    const MAGIC: u32 = 0xfeed_cafe;
    let word = |at: usize| message.get(at..at + 4)?.try_into().ok();
    if !message.starts_with(b"libudev\0") || u32::from_be_bytes(word(8)?) != MAGIC {
        return None;
    }
    let number = |at: usize| usize::try_from(u32::from_ne_bytes(word(at)?)).ok();
    let (start, len) = (number(16)?, number(20)?);
    let fields = message.get(start..start.checked_add(len)?)?;
    let text = std::str::from_utf8(fields).ok()?;
    let action = text.split('\0').find_map(|f| f.strip_prefix("ACTION="))?;
    happened(action, described(text.split('\0'))?)
}

fn happened(action: &str, device: Device) -> Option<DeviceEvent> {
    match action {
        "add" => Some(DeviceEvent::Added(device)),
        "change" => Some(DeviceEvent::Changed(device)),
        "remove" => Some(DeviceEvent::Removed(device)),
        _ => None,
    }
}

/// What udev's rules said about a device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Properties {
    /// The seat it was given to, where that is not the first.
    pub seat: Option<String>,
    /// The output it belongs to (`WL_OUTPUT`).
    pub output: Option<String>,
}

impl Properties {
    /// From udev's record of the device, if it keeps one.
    pub fn of(id: u64) -> Self {
        let (major, minor) = (rustix::fs::major(id), rustix::fs::minor(id));
        std::fs::read_to_string(format!("/run/udev/data/c{major}:{minor}"))
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    fn parse(record: &str) -> Self {
        let value = |key: &str| {
            record.lines().find_map(|line| {
                let (k, v) = line.strip_prefix("E:")?.split_once('=')?;
                (k == key && !v.is_empty()).then(|| v.to_owned())
            })
        };
        Self {
            seat: value("ID_SEAT"),
            output: value("WL_OUTPUT"),
        }
    }

    /// Whether the device is for this seat.
    pub fn on_first_seat(&self) -> bool {
        self.seat.as_deref().is_none_or(|s| s == "seat0")
    }
}

/// How long a new device may stay closed to us before that is an error.
const PATIENCE: Duration = Duration::from_secs(5);
/// How often it is tried meanwhile.
const EVERY: Duration = Duration::from_millis(100);

/// New devices that could not be opened yet.
#[derive(Debug, Default)]
pub struct Retry {
    waiting: BTreeMap<u64, Waiting>,
}

#[derive(Debug)]
struct Waiting {
    device: Device,
    next: Instant,
    until: Instant,
}

impl Retry {
    /// `device` came at `now` and could not be opened: have it tried again. `false` once that has
    /// gone on for too long.
    pub fn again(&mut self, device: &Device, now: Instant) -> bool {
        let waiting = self.waiting.entry(device.id).or_insert_with(|| Waiting {
            device: device.clone(),
            next: now,
            until: now + PATIENCE,
        });
        if now >= waiting.until {
            self.waiting.remove(&device.id);
            return false;
        }
        waiting.next = now + EVERY;
        true
    }

    /// Forget a device: it was opened, or is gone.
    pub fn forget(&mut self, id: u64) {
        self.waiting.remove(&id);
    }

    /// Whether device `id` is to be tried again.
    pub fn waits(&self, id: u64) -> bool {
        self.waiting.contains_key(&id)
    }

    /// The devices to try at `now`.
    pub fn due(&self, now: Instant) -> Vec<Device> {
        self.waiting
            .values()
            .filter(|w| w.next <= now)
            .map(|w| w.device.clone())
            .collect()
    }

    /// When the next is due.
    pub fn next(&self) -> Option<Instant> {
        self.waiting.values().map(|w| w.next).min()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn card(n: u32) -> Device {
        Device {
            kind: Kind::Display,
            id: rustix::fs::makedev(226, n),
            path: format!("/dev/dri/card{n}").into(),
        }
    }

    #[test]
    fn kernel_messages_are_read() {
        let message = |action: &str, name: &str| {
            format!(
                "{action}@/devices/x\0ACTION={action}\0DEVPATH=/devices/x\0SUBSYSTEM=drm\0\
                 HOTPLUG=1\0DEVNAME={name}\0DEVTYPE=drm_minor\0SEQNUM=9\0MAJOR=226\0MINOR=1\0"
            )
        };
        let read = |action: &str, name: &str| parse(message(action, name).as_bytes());
        assert_eq!(read("add", "dri/card1"), Some(DeviceEvent::Added(card(1))));
        assert_eq!(
            read("change", "/dev/dri/card1"),
            Some(DeviceEvent::Changed(card(1)))
        );
        assert_eq!(
            read("remove", "dri/card1"),
            Some(DeviceEvent::Removed(card(1)))
        );
        assert_eq!(read("bind", "dri/card1"), None);
        assert_eq!(read("add", "dri/renderD128"), None, "not for mode setting");
        assert_eq!(read("add", "input/mouse0"), None);
        assert_eq!(parse(b"libudev\0\xfe\xed\xca\xfe"), None);
        assert_eq!(parse(b"add@/devices/x\0ACTION=add\0"), None, "no file");
    }

    #[test]
    fn udevs_messages_are_read() {
        let fields = "ACTION=add\0DEVNAME=/dev/dri/card1\0MAJOR=226\0MINOR=1\0";
        let message = |start: u32, len: usize| {
            let mut m = b"libudev\0".to_vec();
            m.extend(0xfeed_cafeu32.to_be_bytes());
            for n in [40, start, len as u32, 0, 0, 0, 0] {
                m.extend(n.to_ne_bytes());
            }
            m.extend(fields.as_bytes());
            m
        };
        let good = message(40, fields.len());
        assert_eq!(parse_udev(&good), Some(DeviceEvent::Added(card(1))));
        assert_eq!(
            parse_udev(&message(40, fields.len() + 1)),
            None,
            "cut short"
        );
        assert_eq!(parse_udev(&message(u32::MAX, usize::MAX)), None);
        assert_eq!(parse_udev(&good[..12]), None);
        assert_eq!(parse_udev(b"add@/devices/x\0"), None);
    }

    #[test]
    fn devices_are_listed_from_their_class() {
        let dir = std::env::temp_dir().join(format!("stormdesk-devices-{}", std::process::id()));
        for (name, text) in [
            ("event12", "MAJOR=13\nMINOR=76\nDEVNAME=input/event12\n"),
            ("event3", "MAJOR=13\nMINOR=67\nDEVNAME=input/event3\n"),
            ("mouse0", "MAJOR=13\nMINOR=32\nDEVNAME=input/mouse0\n"),
            ("input5", "PRODUCT=3/1/1/1\nNAME=\"A keyboard\"\n"),
        ] {
            let entry = dir.join("input").join(name);
            std::fs::create_dir_all(&entry).unwrap();
            std::fs::write(entry.join("uevent"), text).unwrap();
        }
        let found: Vec<PathBuf> = present_in(&dir, Kind::Input)
            .into_iter()
            .map(|d| d.path)
            .collect();
        assert_eq!(
            found,
            [
                Path::new("/dev/input/event3"),
                Path::new("/dev/input/event12")
            ]
        );
        assert!(present_in(&dir, Kind::Display).is_empty(), "no such class");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn udevs_records_are_read_where_there_are_any() {
        let p =
            Properties::parse("I:12\nE:ID_INPUT=1\nE:WL_OUTPUT=HDMI-A-1\nE:ID_SEAT=seat1\nG:x\n");
        assert_eq!(p.output.as_deref(), Some("HDMI-A-1"));
        assert!(!p.on_first_seat());
        assert!(Properties::parse("E:ID_SEAT=seat0\n").on_first_seat());
        assert!(Properties::default().on_first_seat());
    }

    #[test]
    fn a_closed_device_is_tried_for_a_while() {
        let start = Instant::now();
        let mut retry = Retry::default();
        assert_eq!(retry.next(), None);
        assert!(retry.again(&card(1), start));
        assert!(retry.due(start).is_empty());
        assert_eq!(retry.due(start + EVERY), [card(1)]);
        assert_eq!(retry.next(), Some(start + EVERY));
        assert!(retry.again(&card(1), start + EVERY));
        assert!(!retry.again(&card(1), start + PATIENCE), "enough");
        assert_eq!(retry.next(), None);
    }

    #[test]
    fn the_kernel_can_be_listened_to() {
        let monitor = Monitor::new().unwrap();
        assert!(monitor.poll_fd().is_ok());
        assert!(!matches!(monitor.next(), Some(DeviceEvent::Lost)));
    }
}
