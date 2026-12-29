//! Input devices without libinput (ADR-0012, COMP-022): the kernel's event devices, read and made
//! into what the compositor's state takes.
//!
//! - [`evdev`]: opening and reading a device.
//! - [`decode`]: what a device is, and what its events mean.
//! - [`touchpad`]: pointing, scrolling and clicking with fingers.
//! - [`Inputs`]: the devices in use.
//! - `c`: the same from libinput, with the `c-input` feature.
#![forbid(unsafe_code)]

#[cfg(feature = "c-input")]
pub mod c;
pub mod decode;
pub mod evdev;
pub mod touchpad;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use smithay::backend::input::AxisSource;
use smithay::backend::session::{AsErrno, Session};
use smithay::input::keyboard::LedState;
use stormdesk_proto::ipc::Pointing;
use tracing::{debug, info, warn};

use crate::devices::{Device, Properties};
use evdev::{EventFile, Read};

/// How far one axis was scrolled: in surface pixels, and a wheel's steps in 120ths of a notch.
pub type Scrolled = Option<(f64, Option<i32>)>;

/// What the user did. Times are milliseconds of the monotonic clock; places on a device are from
/// 0 at its left or top to 1.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    /// A key, by its Linux code.
    Key {
        code: u32,
        pressed: bool,
        time: u32,
    },
    /// The pointer moved by this much.
    Motion {
        dx: f64,
        dy: f64,
        time: u32,
    },
    /// The pointer is at this place of a device, which may belong to an output.
    Place {
        at: (f64, f64),
        output: Option<String>,
        time: u32,
    },
    /// A button, by its Linux code.
    Button {
        code: u32,
        pressed: bool,
        time: u32,
    },
    Scroll {
        source: AxisSource,
        horizontal: Scrolled,
        vertical: Scrolled,
        time: u32,
    },
    TouchDown {
        finger: u32,
        at: (f64, f64),
        output: Option<String>,
        time: u32,
    },
    TouchMotion {
        finger: u32,
        at: (f64, f64),
        output: Option<String>,
        time: u32,
    },
    TouchUp {
        finger: u32,
        time: u32,
    },
    TouchCancel,
}

/// Why an input device is not used.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// It is not ours to open, or not yet.
    #[error("not allowed to open it (is the user in the group that owns it, usually input?)")]
    Denied,
    #[error("{0}")]
    Failed(String),
}

/// The input devices in use.
#[derive(Debug, Default)]
pub struct Inputs {
    open: BTreeMap<u64, EventFile>,
    /// When a key that types was last pressed: fingers that then land on a touchpad are the
    /// typing hand's.
    typed: Option<u32>,
    /// The touchpad on which a touch waits for a finger to drag with, and until when.
    waits: Option<(u64, Instant)>,
    pointing: Pointing,
}

impl Inputs {
    /// Use `device`, its lights as `leds`. Whether it is one the compositor uses.
    pub fn open<S: Session>(
        &mut self,
        device: &Device,
        seat: &mut S,
        leds: LedState,
    ) -> Result<Option<&mut EventFile>, OpenError> {
        let properties = Properties::of(device.id);
        if self.open.contains_key(&device.id) || !properties.on_first_seat() {
            return Ok(None);
        }
        let fd = seat.open(&device.path, EventFile::FLAGS).map_err(|e| {
            // EPERM and EACCES.
            if matches!(e.as_errno(), Some(1 | 13)) {
                OpenError::Denied
            } else {
                OpenError::Failed(format!("{e:?}"))
            }
        })?;
        let mut file = match EventFile::new(fd, properties.output) {
            Ok(Ok(file)) => file,
            Ok(Err(unused)) => {
                debug!(path = %device.path.display(), "input device not used");
                let _ = seat.close(unused);
                return Ok(None);
            }
            Err(e) => return Err(OpenError::Failed(e.to_string())),
        };
        file.show_leds(leds);
        file.set_pointing(self.pointing);
        info!(path = %device.path.display(), name = file.name(), kind = ?file.role(), "input device");
        Ok(Some(self.open.entry(device.id).or_insert(file)))
    }

    /// How mice and touchpads are to behave from now on (COMP-026).
    pub fn set_pointing(&mut self, pointing: Pointing) {
        if self.pointing != pointing {
            self.pointing = pointing;
            for file in self.open.values_mut() {
                file.set_pointing(pointing);
            }
        }
    }

    /// Whether device `id` is in use.
    pub fn has(&self, id: u64) -> bool {
        self.open.contains_key(&id)
    }

    /// The devices in use.
    pub fn ids(&self) -> Vec<u64> {
        self.open.keys().copied().collect()
    }

    /// What device `id` has to say. `false` where it is gone, to be closed.
    pub fn read(&mut self, id: u64, events: &mut Vec<InputEvent>) -> bool {
        let Some(file) = self.open.get_mut(&id) else {
            return true;
        };
        let first = events.len();
        let read = file.read(self.typed, events);
        for event in &events[first..] {
            if let InputEvent::Key {
                code,
                pressed: true,
                time,
            } = event
                && !decode::is_modifier(*code)
            {
                self.typed = Some(*time);
            }
        }
        if file.waits() {
            let end = Instant::now() + Duration::from_millis(touchpad::TAP_DRAGS.into());
            // Another pad's is over.
            if let Some((other, _)) = self.waits.replace((id, end)).filter(|w| w.0 != id)
                && let Some(file) = self.open.get_mut(&other)
            {
                file.settle(events);
            }
        } else if self.waits.is_some_and(|w| w.0 == id) {
            self.waits = None;
        }
        match read {
            Read::All => true,
            Read::Gone => false,
            Read::Failed(e) => {
                warn!(id, %e, "reading an input device");
                false
            }
        }
    }

    /// When [`Self::settle`] is due.
    pub fn next(&self) -> Option<Instant> {
        self.waits.map(|(_, end)| end)
    }

    /// End what waited until `now`. Whether anything did.
    pub fn settle(&mut self, now: Instant, events: &mut Vec<InputEvent>) -> bool {
        let Some((id, _)) = self.waits.take_if(|(_, end)| *end <= now) else {
            return false;
        };
        if let Some(file) = self.open.get_mut(&id) {
            file.settle(events);
        }
        true
    }

    /// Stop using device `id`: what was held on it is let go.
    pub fn close<S: Session>(&mut self, id: u64, seat: &mut S, events: &mut Vec<InputEvent>) {
        if let Some(file) = self.open.remove(&id) {
            debug!(name = file.name(), "input device closed");
            let fd = file.close(events);
            if let Err(e) = seat.close(fd) {
                debug!(?e, "closing an input device");
            }
        }
    }

    /// Show the keyboards' lights.
    pub fn show_leds(&mut self, leds: LedState) {
        for file in self.open.values_mut() {
            file.show_leds(leds);
        }
    }
}
