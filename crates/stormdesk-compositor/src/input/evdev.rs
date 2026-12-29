//! An event device's file (`/dev/input/eventN`): what the kernel says it is, and its events, 24
//! bytes each (`struct input_event` on a 64-bit machine).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use rustix::fs::OFlags;
use rustix::time::{ClockId, clock_gettime};
use smithay::input::keyboard::LedState;
use stormdesk_proto::ipc::Pointing;
use tracing::debug;

use super::InputEvent;
use super::decode::{self, Abilities, Bits, Decoder, Raw, Role};
use crate::backend::ioctl::evdev as ask;

/// The size of an event.
const EVENT: usize = 24;

/// How reading a device ended.
#[derive(Debug)]
pub enum Read {
    /// Nothing more for now.
    All,
    /// The device was unplugged.
    Gone,
    Failed(std::io::Error),
}

/// The place among `events`, unless it is the one that a pointer nobody has moved is at.
fn start(events: Vec<InputEvent>) -> Option<InputEvent> {
    events
        .into_iter()
        .find(|e| matches!(e, InputEvent::Place { at, .. } if *at != (0.0, 0.0)))
}

/// An open event device.
#[derive(Debug)]
pub struct EventFile {
    file: File,
    name: String,
    decoder: Decoder,
    start: Option<InputEvent>,
}

impl EventFile {
    /// How to open one: writable for its lights.
    pub const FLAGS: OFlags = OFlags::RDWR
        .union(OFlags::CLOEXEC)
        .union(OFlags::NOCTTY)
        .union(OFlags::NONBLOCK);

    /// The device behind `fd`, which `output` belongs to; `fd` again where it is no device the
    /// compositor uses.
    pub fn new(fd: OwnedFd, output: Option<String>) -> std::io::Result<Result<Self, OwnedFd>> {
        let file = File::from(fd);
        let abilities = abilities(&file)?;
        let Some(decoder) = Decoder::new(abilities, output) else {
            return Ok(Err(file.into()));
        };
        ask::use_monotonic_clock(&file)?;
        let mut device = Self {
            name: ask::name(&file).unwrap_or_default(),
            file,
            decoder,
            start: None,
        };
        // Fingers may be on it already. What they did is not told, only where they are from now.
        let mut before = Vec::new();
        device.look(&mut before);
        device.start = start(before);
        Ok(Ok(device))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Where an absolute pointer was when it was opened: the kernel tells no move to the place where
    /// it is already.
    pub fn take_start(&mut self) -> Option<InputEvent> {
        self.start.take()
    }

    pub fn role(&self) -> Role {
        self.decoder.role()
    }

    /// How a mouse or touchpad is to behave from now on (COMP-026).
    pub fn set_pointing(&mut self, pointing: Pointing) {
        self.decoder.set_pointing(pointing);
    }

    /// Whether a touch waits for a finger to drag with.
    pub fn waits(&self) -> bool {
        self.decoder.waits()
    }

    /// No finger came.
    pub fn settle(&mut self, events: &mut Vec<InputEvent>) {
        self.decoder.settle(events);
    }

    /// Read what there is.
    pub fn read(&mut self, typed: Option<u32>, events: &mut Vec<InputEvent>) -> Read {
        let mut buf = [0u8; EVENT * 64];
        loop {
            let len = match self.file.read(&mut buf) {
                Ok(0) => return Read::Gone,
                Ok(len) => len,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Read::All,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.raw_os_error() == Some(rustix::io::Errno::NODEV.raw_os_error()) => {
                    return Read::Gone;
                }
                Err(e) => return Read::Failed(e),
            };
            for event in buf[..len].as_chunks::<EVENT>().0 {
                if self.decoder.feed(raw(event), typed, events) == decode::Next::Look {
                    debug!(name = self.name, "events were lost");
                    self.look(events);
                }
            }
        }
    }

    /// Take the device as it is now, after events were lost.
    fn look(&mut self, events: &mut Vec<InputEvent>) {
        let time = now();
        for (kind, code, value) in self.snapshot() {
            let raw = Raw {
                time,
                kind,
                code,
                value,
            };
            self.decoder.feed(raw, None, events);
        }
        self.decoder.feed(Raw::report(time), None, events);
    }

    /// The events that would make the device what it is.
    fn snapshot(&self) -> Vec<(u16, u16, i32)> {
        let mut now = Vec::new();
        let abilities = self.decoder.abilities();
        if let Ok(down) = ask::keys_down(&self.file).map(|b| Bits::new(&b)) {
            // A key pressed meanwhile stays unpressed: whether it was before or after the others is
            // lost, and a shortcut must not be made of them. Fingers' "keys" are states.
            for code in abilities.keys.iter() {
                if !down.has(code) || decode::is_touch_state(code) {
                    now.push((decode::EV_KEY, code, i32::from(down.has(code))));
                }
            }
        }
        let axis = |code: u16| {
            let short = u8::try_from(code).ok()?;
            ask::axis(&self.file, short).ok().map(|a| a.value)
        };
        for code in [decode::ABS_X, decode::ABS_Y] {
            if abilities.axes.contains_key(&code)
                && let Some(value) = axis(code)
            {
                now.push((decode::EV_ABS, code, value));
            }
        }
        if let Some(slots) = abilities.slots() {
            let values: Vec<(u16, [i32; ask::SLOTS])> = decode::SLOT_AXES
                .into_iter()
                .filter(|c| abilities.axes.contains_key(c))
                .filter_map(|c| Some((c, ask::slots(&self.file, c).ok()?)))
                .collect();
            for slot in 0..slots.min(ask::SLOTS) {
                now.push((decode::EV_ABS, decode::ABS_MT_SLOT, slot as i32));
                now.extend(values.iter().map(|(c, v)| (decode::EV_ABS, *c, v[slot])));
            }
            if let Some(slot) = axis(decode::ABS_MT_SLOT) {
                now.push((decode::EV_ABS, decode::ABS_MT_SLOT, slot));
            }
        }
        now
    }

    /// Show these lights, where the device has them.
    pub fn show_leds(&mut self, leds: LedState) {
        let abilities = self.decoder.abilities();
        let mut bytes = Vec::new();
        for (code, on) in [
            (decode::LED_NUM, leds.num),
            (decode::LED_CAPS, leds.caps),
            (decode::LED_SCROLL, leds.scroll),
        ] {
            if abilities.leds.has(code) {
                bytes.extend(event_bytes(
                    decode::EV_LED,
                    code,
                    i32::from(on == Some(true)),
                ));
            }
        }
        if bytes.is_empty() {
            return;
        }
        bytes.extend(event_bytes(decode::EV_SYN, decode::SYN_REPORT, 0));
        if let Err(e) = self.file.write_all(&bytes) {
            debug!(name = self.name, %e, "keyboard lights");
        }
    }

    /// Let go of what is held on it, and give the file back.
    pub fn close(mut self, events: &mut Vec<InputEvent>) -> OwnedFd {
        self.decoder.let_go(now(), events);
        self.file.into()
    }
}

impl AsFd for EventFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

/// Milliseconds of the monotonic clock, as events carry them.
fn now() -> u32 {
    let t = clock_gettime(ClockId::Monotonic);
    let since = Duration::new(
        u64::try_from(t.tv_sec).unwrap_or(0),
        u32::try_from(t.tv_nsec).unwrap_or(0),
    );
    // Wraps after 49 days, as Wayland's times do.
    since.as_millis() as u32
}

/// What the kernel says a device can do.
fn abilities(file: &File) -> std::io::Result<Abilities> {
    let codes = |kind: u16| ask::codes(file, kind as u8).map(|b| Bits::new(&b));
    let kinds = codes(0)?;
    let of = |kind: u16| {
        if kinds.has(kind) {
            codes(kind)
        } else {
            Ok(Bits::default())
        }
    };
    let absolute = of(decode::EV_ABS)?;
    let mut axes = BTreeMap::new();
    // The kernel has 64 absolute axes.
    for code in 0..64u8 {
        if absolute.has(code.into()) {
            axes.insert(code.into(), ask::axis(file, code)?);
        }
    }
    Ok(Abilities {
        keys: of(decode::EV_KEY)?,
        relative: of(decode::EV_REL)?,
        leds: of(decode::EV_LED)?,
        properties: Bits::new(&ask::properties(file)?),
        axes,
    })
}

fn raw(bytes: &[u8; EVENT]) -> Raw {
    let part = |at: usize| {
        let mut b = [0; 8];
        b.copy_from_slice(&bytes[at..at + 8]);
        b
    };
    let (seconds, micros) = (i64::from_ne_bytes(part(0)), i64::from_ne_bytes(part(8)));
    let [k0, k1, c0, c1, v0, v1, v2, v3] = part(16);
    Raw {
        time: (seconds.wrapping_mul(1000).wrapping_add(micros / 1000)) as u32,
        kind: u16::from_ne_bytes([k0, k1]),
        code: u16::from_ne_bytes([c0, c1]),
        value: i32::from_ne_bytes([v0, v1, v2, v3]),
    }
}

/// An event to write; the kernel sets its time.
fn event_bytes(kind: u16, code: u16, value: i32) -> [u8; EVENT] {
    let mut bytes = [0; EVENT];
    bytes[16..18].copy_from_slice(&kind.to_ne_bytes());
    bytes[18..20].copy_from_slice(&code.to_ne_bytes());
    bytes[20..24].copy_from_slice(&value.to_ne_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// COMP-022-c: one that has been used says where it is.
    #[test]
    fn where_a_pointer_starts() {
        let place = |at| InputEvent::Place {
            at,
            output: None,
            time: 1,
        };
        assert_eq!(start(vec![place((0.5, 0.0))]), Some(place((0.5, 0.0))));
        assert_eq!(start(vec![place((0.0, 0.0))]), None);
        assert_eq!(start(vec![InputEvent::TouchCancel]), None);
    }

    #[test]
    fn events_are_read_as_the_kernel_lays_them_out() {
        let mut bytes = event_bytes(decode::EV_REL, 1, -3);
        bytes[..8].copy_from_slice(&12i64.to_ne_bytes());
        bytes[8..16].copy_from_slice(&345_678i64.to_ne_bytes());
        assert_eq!(
            raw(&bytes),
            Raw {
                time: 12_345,
                kind: decode::EV_REL,
                code: 1,
                value: -3
            }
        );
    }
}
