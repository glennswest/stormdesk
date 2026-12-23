//! Input from libinput (the `c-input` feature), as [`InputEvent`]s.
#![forbid(unsafe_code)]

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, ButtonState, Event as _, InputEvent as Theirs, KeyState,
    KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent, TouchEvent,
    TouchSlot,
};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::session::Session;
use smithay::input::keyboard::LedState;
use smithay::reexports::input::{self, Libinput};
use tracing::debug;

use super::InputEvent;

/// An event as libinput gives it.
pub type LibinputEvent = Theirs<LibinputInputBackend>;

/// libinput's devices.
#[derive(Debug)]
pub struct LibinputInputs {
    libinput: Libinput,
    keyboards: Vec<input::Device>,
}

impl LibinputInputs {
    /// The devices of `seat`, opened through it, and where their events come from.
    pub fn new<S: Session + 'static>(seat: S) -> Result<(Self, LibinputInputBackend), String> {
        let name = seat.seat();
        let mut libinput = Libinput::new_with_udev(LibinputSessionInterface::from(seat));
        libinput.udev_assign_seat(&name).map_err(|()| name)?;
        let source = LibinputInputBackend::new(libinput.clone());
        Ok((
            Self {
                libinput,
                keyboards: Vec::new(),
            },
            source,
        ))
    }

    /// Close the devices.
    pub fn suspend(&self) {
        self.libinput.suspend();
    }

    /// Open them again. Whether all came back.
    pub fn resume(&mut self) -> bool {
        self.libinput.resume().is_ok()
    }

    pub fn show_leds(&mut self, leds: LedState) {
        for k in &mut self.keyboards {
            k.led_update(leds.into());
        }
    }

    /// What `event` says the user did.
    pub fn translate(&mut self, event: LibinputEvent, leds: LedState) -> Option<InputEvent> {
        Some(match event {
            Theirs::DeviceAdded { mut device } => {
                debug!(name = device.name(), "input device added");
                if device.has_capability(input::DeviceCapability::Keyboard) {
                    device.led_update(leds.into());
                    self.keyboards.push(device);
                }
                return None;
            }
            Theirs::DeviceRemoved { device } => {
                debug!(name = device.name(), "input device removed");
                self.keyboards.retain(|k| *k != device);
                return None;
            }
            Theirs::Keyboard { event } => InputEvent::Key {
                // The compositor's codes are Linux's, 8 below the keyboard map's.
                code: event.key_code().raw().saturating_sub(8),
                pressed: event.state() == KeyState::Pressed,
                time: event.time_msec(),
            },
            Theirs::PointerMotion { event } => InputEvent::Motion {
                dx: event.delta_x(),
                dy: event.delta_y(),
                time: event.time_msec(),
            },
            Theirs::PointerMotionAbsolute { event } => InputEvent::Place {
                at: share(&event),
                output: output(&event.device()),
                time: event.time_msec(),
            },
            Theirs::PointerButton { event } => InputEvent::Button {
                code: event.button_code(),
                pressed: event.state() == ButtonState::Pressed,
                time: event.time_msec(),
            },
            Theirs::PointerAxis { event } => {
                let amount = |axis: Axis| {
                    let v120 = event.amount_v120(axis).map(|v| v.round() as i32);
                    event.amount(axis).map(|v| (v, v120))
                };
                InputEvent::Scroll {
                    source: event.source(),
                    horizontal: amount(Axis::Horizontal),
                    vertical: amount(Axis::Vertical),
                    time: event.time_msec(),
                }
            }
            Theirs::TouchDown { event } => InputEvent::TouchDown {
                finger: finger(event.slot()),
                at: share(&event),
                output: output(&event.device()),
                time: event.time_msec(),
            },
            Theirs::TouchMotion { event } => InputEvent::TouchMotion {
                finger: finger(event.slot()),
                at: share(&event),
                output: output(&event.device()),
                time: event.time_msec(),
            },
            Theirs::TouchUp { event } => InputEvent::TouchUp {
                finger: finger(event.slot()),
                time: event.time_msec(),
            },
            Theirs::TouchCancel { .. } => InputEvent::TouchCancel,
            // Each touch event is a frame of its own; gestures, tablets and switches are not
            // used yet.
            _ => return None,
        })
    }
}

/// Where an absolute event is on its device, from 0 to 1.
fn share(event: &impl AbsolutePositionEvent<LibinputInputBackend>) -> (f64, f64) {
    /// Finer than any device, since the library scales to whole sizes.
    const WHOLE: i32 = 1 << 20;
    (
        event.x_transformed(WHOLE) / f64::from(WHOLE),
        event.y_transformed(WHOLE) / f64::from(WHOLE),
    )
}

/// The output udev says the device belongs to.
fn output(device: &input::Device) -> Option<String> {
    device.output_name().map(|n| n.to_string())
}

/// A finger's number; a device for one finger does not number it.
fn finger(slot: TouchSlot) -> u32 {
    u32::try_from(i32::from(slot)).unwrap_or(0)
}
