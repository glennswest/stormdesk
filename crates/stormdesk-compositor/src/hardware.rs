//! Which implementation the DRM/KMS backend gets its seat and its devices from: ours, or the C
//! library's where its feature is on (`c-seat`, `c-devices`, `c-input`; ADR-0012). What they tell
//! is put in one queue, in our terms.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use smithay::reexports::drm::control::crtc;

use crate::devices::{DeviceEvent, Kind, Monitor};
use crate::headless::Headless;
use crate::seat::SeatEvent;

/// What the devices told the event loop, handled after each dispatch.
pub(crate) enum Event {
    Seat(SeatEvent),
    Device(DeviceEvent),
    /// This input device has something to read.
    #[cfg(not(feature = "c-input"))]
    Readable(u64),
    #[cfg(feature = "c-input")]
    Input(crate::input::c::LibinputEvent),
    /// A monitor on this device's CRTC showed the frame queued for it.
    Shown(u64, crtc::Handle),
}

pub(crate) type Events = Rc<RefCell<Vec<Event>>>;

/// Display devices are found by us, not by udev.
pub(crate) const OUR_DISPLAYS: bool = cfg!(not(feature = "c-devices"));
/// Input devices are found and read by us, not by libinput.
pub(crate) const OUR_INPUTS: bool = cfg!(not(feature = "c-input"));

#[cfg(not(feature = "c-seat"))]
pub(crate) use ours::{Session, left, take_seat, taken};
#[cfg(feature = "c-seat")]
pub(crate) use theirs::{Session, left, take_seat, taken};

#[cfg(not(feature = "c-seat"))]
mod ours {
    use super::{Event, Events, Generic, Headless, Interest, Mode, PostAction, Rc};
    use crate::seat::{Seat, SeatSignals};

    pub(crate) type Session = Seat;

    /// Take the seat this process is on.
    pub(crate) fn take_seat(comp: &mut Headless, events: &Events) -> Result<Session, String> {
        let (seat, signals) = Seat::take().map_err(|e| e.to_string())?;
        for (stream, event) in signals.streams() {
            let queue = Rc::clone(events);
            let source = Generic::new(stream, Interest::READ, Mode::Level);
            comp.insert_source(source, move |_, stream, _| {
                if SeatSignals::read(stream) {
                    queue.borrow_mut().push(Event::Seat(event));
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| e.to_string())?;
        }
        Ok(seat)
    }

    /// The devices were let go: the other session may have them.
    pub(crate) fn left(seat: &Session) {
        seat.left();
    }

    /// Whether the seat is really ours again.
    pub(crate) fn taken(seat: &Session) -> bool {
        seat.taken()
    }
}

#[cfg(feature = "c-seat")]
mod theirs {
    use smithay::backend::session::Event as SessionEvent;
    use smithay::backend::session::libseat::LibSeatSession;

    use super::{Event, Events, Headless, Rc};
    use crate::seat::SeatEvent;

    pub(crate) type Session = LibSeatSession;

    /// Take the seat this process is on, from libseat.
    pub(crate) fn take_seat(comp: &mut Headless, events: &Events) -> Result<Session, String> {
        let (session, notifier) = LibSeatSession::new().map_err(|e| {
            format!("{e} (is seatd or logind running, and this a virtual terminal?)")
        })?;
        let queue = Rc::clone(events);
        comp.insert_source(notifier, move |e, (), _| {
            queue.borrow_mut().push(Event::Seat(match e {
                SessionEvent::PauseSession => SeatEvent::Leave,
                SessionEvent::ActivateSession => SeatEvent::Taken,
            }));
        })
        .map_err(|e| e.to_string())?;
        Ok(session)
    }

    /// libseat answers by itself.
    pub(crate) fn left(_: &Session) {}

    /// It says so only when it is.
    pub(crate) fn taken(_: &Session) -> bool {
        true
    }
}

/// Hear of the devices we find ourselves as they come and go.
pub(crate) fn watch_devices(comp: &mut Headless, events: &Events) -> std::io::Result<()> {
    if !OUR_DISPLAYS && !OUR_INPUTS {
        return Ok(());
    }
    let monitor = Monitor::new()?;
    let queue = Rc::clone(events);
    let source = Generic::new(monitor.poll_fd()?, Interest::READ, Mode::Level);
    comp.insert_source(source, move |_, _, _| {
        while let Some(event) = monitor.next() {
            let ours = match &event {
                DeviceEvent::Added(d) | DeviceEvent::Changed(d) | DeviceEvent::Removed(d) => {
                    match d.kind {
                        Kind::Display => OUR_DISPLAYS,
                        Kind::Input => OUR_INPUTS,
                    }
                }
                DeviceEvent::Lost => true,
            };
            if ours {
                queue.borrow_mut().push(Event::Device(event));
            }
        }
        Ok(PostAction::Continue)
    })
    .map(|_| ())
    .map_err(std::io::Error::other)
}

/// The display devices there are, and those udev finds from now on.
#[cfg(feature = "c-devices")]
pub(crate) fn udev_displays(
    comp: &mut Headless,
    events: &Events,
    seat: &str,
) -> std::io::Result<Vec<crate::devices::Device>> {
    use smithay::backend::udev::{UdevBackend, UdevEvent};

    use crate::devices::Device;

    let device = |id, path: &std::path::Path| Device {
        kind: Kind::Display,
        id,
        path: path.to_path_buf(),
    };
    let udev = UdevBackend::new(seat)?;
    let there = udev.device_list().map(|(id, p)| device(id, p)).collect();
    let queue = Rc::clone(events);
    comp.insert_source(udev, move |e, (), _| {
        // Only a new device's path is used.
        let gone = std::path::Path::new("");
        queue.borrow_mut().push(Event::Device(match e {
            UdevEvent::Added { device_id, path } => DeviceEvent::Added(device(device_id, &path)),
            UdevEvent::Changed { device_id } => DeviceEvent::Changed(device(device_id, gone)),
            UdevEvent::Removed { device_id } => DeviceEvent::Removed(device(device_id, gone)),
        }));
    })
    .map_err(std::io::Error::other)?;
    Ok(there)
}

/// Have [`Event::Readable`] for input device `id` whenever `file` has something to read.
#[cfg(not(feature = "c-input"))]
pub(crate) fn watch_input(
    comp: &mut Headless,
    events: &Events,
    id: u64,
    file: std::os::fd::BorrowedFd<'_>,
) -> Result<smithay::reexports::calloop::RegistrationToken, crate::headless::HeadlessError> {
    let source = Generic::new(file.try_clone_to_owned()?, Interest::READ, Mode::Level);
    let queue = Rc::clone(events);
    comp.insert_source(source, move |_, _, _| {
        queue.borrow_mut().push(Event::Readable(id));
        Ok(PostAction::Continue)
    })
}
