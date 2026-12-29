//! What an event device is, and what its events mean: independent of any file, so the tests feed
//! it events (`Documentation/input/event-codes.rst` and `multi-touch-protocol.rst` of the kernel).
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use smithay::backend::input::AxisSource;

use stormdesk_proto::ipc::Pointing;

use super::InputEvent;
use super::touchpad::{Pad, Touchpad};
use crate::backend::ioctl::evdev::Axis;

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_ABS: u16 = 3;
pub const EV_LED: u16 = 0x11;

pub const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;

const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;

pub const ABS_X: u16 = 0;
pub const ABS_Y: u16 = 1;
pub const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TOOL_TYPE: u16 = 0x37;
const ABS_MT_TRACKING_ID: u16 = 0x39;
/// What each finger's slot holds. The tracking number is last: a finger is new once its place is
/// known.
pub const SLOT_AXES: [u16; 4] = [
    ABS_MT_POSITION_X,
    ABS_MT_POSITION_Y,
    ABS_MT_TOOL_TYPE,
    ABS_MT_TRACKING_ID,
];
const TOOL_PALM: i32 = 2;

pub const LED_NUM: u16 = 0;
pub const LED_CAPS: u16 = 1;
pub const LED_SCROLL: u16 = 2;

pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;
const BTN_JOYSTICK: u16 = 0x120;
const BTN_GAMEPAD: u16 = 0x130;
const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOUCH: u16 = 0x14a;
const BTN_STYLUS: u16 = 0x14b;
const BTN_TOOL_DOUBLETAP: u16 = 0x14d;
const BTN_TOOL_TRIPLETAP: u16 = 0x14e;

const PROP_DIRECT: u16 = 1;
const PROP_BUTTONPAD: u16 = 2;
const PROP_ACCELEROMETER: u16 = 6;

/// How far a wheel's notch scrolls, in surface pixels.
const NOTCH: f64 = 15.0;

/// A set of codes, a bit each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bits(Vec<u8>);

impl Bits {
    pub fn new(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }

    pub fn has(&self, code: u16) -> bool {
        self.0
            .get(usize::from(code / 8))
            .is_some_and(|b| b & (1 << (code % 8)) != 0)
    }

    pub fn iter(&self) -> impl Iterator<Item = u16> {
        (0..self.0.len() * 8)
            .filter_map(|c| u16::try_from(c).ok())
            .filter(|c| self.has(*c))
    }
}

impl FromIterator<u16> for Bits {
    fn from_iter<I: IntoIterator<Item = u16>>(codes: I) -> Self {
        let mut bytes = Vec::new();
        for code in codes {
            let at = usize::from(code / 8);
            if bytes.len() <= at {
                bytes.resize(at + 1, 0);
            }
            bytes[at] |= 1 << (code % 8);
        }
        Self(bytes)
    }
}

/// What a device can do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Abilities {
    pub keys: Bits,
    pub relative: Bits,
    pub leds: Bits,
    pub properties: Bits,
    pub axes: BTreeMap<u16, Axis>,
}

impl Abilities {
    /// How many fingers it tells apart, where it does.
    pub fn slots(&self) -> Option<usize> {
        let most = usize::try_from(self.axes.get(&ABS_MT_SLOT)?.max).ok()?;
        self.axes
            .contains_key(&ABS_MT_TRACKING_ID)
            .then_some(most + 1)
    }

    /// The horizontal and vertical axes of its surface.
    fn surface(&self) -> Option<(Axis, Axis)> {
        let pair = |x: u16, y: u16| Some((*self.axes.get(&x)?, *self.axes.get(&y)?));
        let fingers = self
            .slots()
            .and_then(|_| pair(ABS_MT_POSITION_X, ABS_MT_POSITION_Y));
        fingers.or_else(|| pair(ABS_X, ABS_Y))
    }

    /// What it is, if anything the compositor uses. A device may be a keyboard as well as any
    /// other: a pointer's side buttons may type.
    fn role(&self) -> Option<Role> {
        if self.properties.has(PROP_ACCELEROMETER) {
            return None;
        }
        let keys = self.keys.iter().any(is_key);
        let surface = self.surface().is_some();
        let pen = self.keys.has(BTN_TOOL_PEN) || self.keys.has(BTN_STYLUS);
        let game = self.keys.has(BTN_JOYSTICK) || self.keys.has(BTN_GAMEPAD);
        if surface && !pen && !game {
            let finger = self.keys.has(BTN_TOOL_FINGER) && !self.properties.has(PROP_DIRECT);
            if self.properties.has(PROP_BUTTONPAD) || finger {
                return Some(Role::Touchpad);
            }
            // A mouse's button on a surface nobody touches directly: a virtual machine's pointer,
            // which may say it is "touched" as well.
            let direct = self.properties.has(PROP_DIRECT) || self.slots().is_some();
            if self.keys.has(BTN_LEFT) && !direct {
                return Some(Role::AbsolutePointer);
            }
            if self.keys.has(BTN_TOUCH) || (self.slots().is_some() && !self.keys.has(BTN_LEFT)) {
                return Some(Role::Touchscreen);
            }
            if self.keys.has(BTN_LEFT) {
                return Some(Role::AbsolutePointer);
            }
        }
        if self.relative.has(REL_X) && self.relative.has(REL_Y) {
            return Some(Role::Pointer);
        }
        // Drawing tablets and game controllers are left to applications.
        ((keys && !pen && !game) || self.relative.has(REL_WHEEL)).then_some(Role::Keyboard)
    }
}

/// What a device is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Keys, and perhaps a wheel.
    Keyboard,
    /// A mouse, trackball or pointing stick.
    Pointer,
    /// A pointer that says where it is: a virtual machine's.
    AbsolutePointer,
    Touchpad,
    Touchscreen,
}

/// Whether a code of the key events is a key: not a button, a finger's state or a controller's.
fn is_key(code: u16) -> bool {
    matches!(code, 1..0x100 | 0x160..0x220 | 0x224..0x2c0)
}

/// Whether a code is a pointer's button.
fn is_button(code: u16) -> bool {
    matches!(code, 0x100..=0x109 | 0x110..=0x117)
}

/// Whether a code of the key events says how many fingers there are.
pub fn is_touch_state(code: u16) -> bool {
    matches!(code, BTN_TOOL_PEN..=0x14f)
}

/// Shift, Control, Alt and Super: held for a shortcut, not to type.
pub fn is_modifier(code: u32) -> bool {
    matches!(code, 29 | 42 | 54 | 56 | 97 | 100 | 125 | 126)
}

/// An event as the kernel gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raw {
    pub time: u32,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

impl Raw {
    /// The end of what happened at once.
    pub fn report(time: u32) -> Self {
        Self {
            time,
            kind: EV_SYN,
            code: SYN_REPORT,
            value: 0,
        }
    }
}

/// What to do after an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    GoOn,
    /// Events were lost: ask the device what it is like now, and feed that.
    Look,
}

/// A finger's slot.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Slot {
    /// The finger's number; below 0 where there is none.
    tracking: Option<i32>,
    x: i32,
    y: i32,
    palm: bool,
}

/// Makes a device's events into the compositor's.
#[derive(Debug)]
pub struct Decoder {
    abilities: Abilities,
    role: Role,
    output: Option<String>,
    surface: (Axis, Axis),
    /// The keys and buttons that are down, as they were told.
    down: BTreeSet<u16>,
    /// Since the last report.
    changed: Vec<(u16, bool)>,
    moved: (i32, i32),
    /// Wheel steps, right and up, in 120ths of a notch.
    wheel: (i32, i32),
    last_motion: Option<u32>,
    place: (i32, i32),
    placed: bool,
    slots: Vec<Slot>,
    slot: usize,
    /// A device that does not tell fingers apart: whether it is touched, and by how many.
    touched: bool,
    fingers: usize,
    /// The fingers a touch screen's clients know of.
    told: BTreeMap<usize, (i32, i32, i32)>,
    pad: Option<Touchpad>,
    pointing: Pointing,
    /// The left and right buttons are exchanged. It changes only while neither is down.
    exchanged: bool,
    lost: bool,
}

impl Decoder {
    /// For a device with these `abilities`, belonging to `output`; `None` for one the compositor
    /// does not use.
    pub fn new(abilities: Abilities, output: Option<String>) -> Option<Self> {
        let role = abilities.role()?;
        let surface = abilities.surface().unwrap_or_default();
        let pad = (role == Role::Touchpad)
            .then(|| Touchpad::new(abilities.properties.has(PROP_BUTTONPAD), surface));
        // One slot stands for the finger of a device that does not number them.
        let slots = vec![Slot::default(); abilities.slots().unwrap_or(1).clamp(1, 256)];
        Some(Self {
            abilities,
            role,
            output,
            surface,
            down: BTreeSet::new(),
            changed: Vec::new(),
            moved: (0, 0),
            wheel: (0, 0),
            last_motion: None,
            place: (0, 0),
            placed: false,
            slots,
            slot: 0,
            touched: false,
            fingers: 0,
            told: BTreeMap::new(),
            pad,
            pointing: Pointing::default(),
            exchanged: false,
            lost: false,
        })
    }

    /// How a mouse or touchpad is to behave from now on (COMP-026).
    pub fn set_pointing(&mut self, pointing: Pointing) {
        self.pointing = pointing;
        if let Some(pad) = &mut self.pad {
            pad.set_pointing(pointing);
        }
        self.exchange();
    }

    /// Whether a touch waits for a finger to drag with ([`Touchpad::waits`]).
    pub fn waits(&self) -> bool {
        self.pad.as_ref().is_some_and(Touchpad::waits)
    }

    /// No finger came ([`Touchpad::settle`]).
    pub fn settle(&mut self, events: &mut Vec<InputEvent>) {
        if let Some(pad) = &mut self.pad {
            pad.settle(events);
        }
    }

    /// Exchange the buttons as asked, once what was pressed before has been let go.
    fn exchange(&mut self) {
        let held = |c: &u16| matches!(*c, BTN_LEFT | BTN_RIGHT);
        if !self.down.iter().any(held) && !self.changed.iter().any(|(c, _)| held(c)) {
            self.exchanged = self.pointing.left_handed && self.pad.is_none();
        }
    }

    /// The code a button or key is told as.
    fn told_as(&self, code: u16) -> u16 {
        match code {
            BTN_LEFT if self.exchanged => BTN_RIGHT,
            BTN_RIGHT if self.exchanged => BTN_LEFT,
            _ => code,
        }
    }

    pub fn role(&self) -> Role {
        self.role
    }

    pub fn abilities(&self) -> &Abilities {
        &self.abilities
    }

    /// Take an event; what the user did is added to `events` at the end of each report. `typed` is
    /// when the user last typed.
    pub fn feed(&mut self, raw: Raw, typed: Option<u32>, events: &mut Vec<InputEvent>) -> Next {
        if raw.kind == EV_SYN && raw.code == SYN_DROPPED {
            self.lost = true;
            // What was read of this report is not told either, so it did not happen.
            for (code, pressed) in std::mem::take(&mut self.changed).into_iter().rev() {
                if pressed {
                    self.down.remove(&code);
                } else {
                    self.down.insert(code);
                }
            }
            return Next::GoOn;
        }
        if self.lost {
            // Up to the next report nothing can be trusted.
            if raw.kind == EV_SYN && raw.code == SYN_REPORT {
                self.lost = false;
                self.moved = (0, 0);
                self.wheel = (0, 0);
                return Next::Look;
            }
            return Next::GoOn;
        }
        match raw.kind {
            EV_SYN if raw.code == SYN_REPORT => self.report(raw.time, typed, events),
            // 2 is a key repeating: clients repeat keys themselves.
            EV_KEY if raw.value != 2 => self.key(raw.code, raw.value != 0),
            EV_REL => self.relative(raw.code, raw.value),
            EV_ABS => self.absolute(raw.code, raw.value),
            _ => {}
        }
        Next::GoOn
    }

    fn key(&mut self, code: u16, pressed: bool) {
        match code {
            BTN_TOUCH => self.touched = pressed,
            BTN_TOOL_FINGER | BTN_TOOL_DOUBLETAP | BTN_TOOL_TRIPLETAP => {
                let count = match code {
                    BTN_TOOL_FINGER => 1,
                    BTN_TOOL_DOUBLETAP => 2,
                    _ => 3,
                };
                if pressed {
                    self.fingers = count;
                } else if self.fingers == count {
                    self.fingers = 0;
                }
            }
            code if is_key(code) || is_button(code) => {
                let differs = if pressed {
                    self.down.insert(code)
                } else {
                    self.down.remove(&code)
                };
                if differs {
                    self.changed.push((code, pressed));
                }
            }
            _ => {}
        }
    }

    fn relative(&mut self, code: u16, value: i32) {
        // Only a wheel that does not count finer steps is counted by its notches.
        let notches = |fine: u16| {
            if self.abilities.relative.has(fine) {
                0
            } else {
                120
            }
        };
        let (across, up) = (notches(REL_HWHEEL_HI_RES), notches(REL_WHEEL_HI_RES));
        let add = |to: &mut i32, v: i32| *to = to.saturating_add(v);
        match code {
            REL_X => add(&mut self.moved.0, value),
            REL_Y => add(&mut self.moved.1, value),
            REL_HWHEEL => add(&mut self.wheel.0, value.saturating_mul(across)),
            REL_WHEEL => add(&mut self.wheel.1, value.saturating_mul(up)),
            REL_HWHEEL_HI_RES => add(&mut self.wheel.0, value),
            REL_WHEEL_HI_RES => add(&mut self.wheel.1, value),
            _ => {}
        }
    }

    fn absolute(&mut self, code: u16, value: i32) {
        match code {
            ABS_X => {
                self.place.0 = value;
                self.placed = true;
            }
            ABS_Y => {
                self.place.1 = value;
                self.placed = true;
            }
            ABS_MT_SLOT => self.slot = usize::try_from(value).unwrap_or(usize::MAX),
            _ => {
                // A slot beyond those the device said it has is nobody's.
                let Some(slot) = self.slots.get_mut(self.slot) else {
                    return;
                };
                match code {
                    ABS_MT_POSITION_X => slot.x = value,
                    ABS_MT_POSITION_Y => slot.y = value,
                    ABS_MT_TOOL_TYPE => slot.palm = value == TOOL_PALM,
                    ABS_MT_TRACKING_ID => slot.tracking = (value >= 0).then_some(value),
                    _ => {}
                }
            }
        }
    }

    fn report(&mut self, time: u32, typed: Option<u32>, events: &mut Vec<InputEvent>) {
        if self.abilities.slots().is_none() {
            // The one finger there is to follow. Its number changes with how many there are, since
            // its place then jumps from one to another.
            let fingers = self.fingers.max(1) as i32;
            self.slots[0] = Slot {
                tracking: self.touched.then_some(fingers),
                x: self.place.0,
                y: self.place.1,
                palm: false,
            };
        }
        // Where the pointer is first, then what was pressed there.
        match self.role {
            Role::Touchscreen => self.touches(time, events),
            Role::AbsolutePointer if self.placed => events.push(InputEvent::Place {
                at: self.share(self.place.0, self.place.1),
                output: self.output.clone(),
                time,
            }),
            _ => {}
        }
        self.placed = false;
        if self.moved != (0, 0) {
            let (dx, dy) = self.pointed(time);
            events.push(InputEvent::Motion { dx, dy, time });
        }
        let changed = std::mem::take(&mut self.changed);
        if let Some(pad) = &mut self.pad {
            let fingers: Vec<(i32, i32, i32)> = self
                .slots
                .iter()
                .filter(|s| !s.palm)
                .filter_map(|s| Some((s.tracking?, s.x, s.y)))
                .collect();
            // A device that follows one finger still says how many there are.
            let count = fingers
                .len()
                .max(if fingers.is_empty() { 0 } else { self.fingers });
            let typing = self.pointing.ignore_while_typing
                && typed.is_some_and(|t| time.wrapping_sub(t) < Touchpad::TYPING);
            let (keys, buttons): (Vec<_>, Vec<_>) =
                changed.into_iter().partition(|(code, _)| is_key(*code));
            for (code, pressed) in keys {
                events.push(pressed_event(code, pressed, time));
            }
            pad.report(
                &Pad {
                    fingers: &fingers,
                    count,
                    buttons: &buttons,
                    typing,
                    time,
                },
                events,
            );
        } else {
            for (code, pressed) in changed {
                events.push(pressed_event(self.told_as(code), pressed, time));
            }
            self.exchange();
        }
        let (right, up) = std::mem::take(&mut self.wheel);
        if (right, up) != (0, 0) {
            let turned =
                |steps: i32| (steps != 0).then(|| (f64::from(steps) / 120.0 * NOTCH, Some(steps)));
            events.push(InputEvent::Scroll {
                source: AxisSource::Wheel,
                horizontal: turned(right),
                vertical: turned(up.saturating_neg()),
                time,
            });
        }
    }

    /// How far the pointer goes for what the device moved: as far at a careful pace, up to 2.5
    /// times as far when it is swept, and by the speed the user chose.
    fn pointed(&mut self, time: u32) -> (f64, f64) {
        let (x, y) = std::mem::take(&mut self.moved);
        let (x, y) = (f64::from(x), f64::from(y));
        // After a pause nothing says how fast this was: as if it took a usual report's time.
        let took = self
            .last_motion
            .map(|t| time.wrapping_sub(t))
            .filter(|t| *t < 50)
            .map_or(8.0, |t| f64::from(t.max(1)));
        self.last_motion = Some(time);
        let swept = if self.pointing.mouse_acceleration {
            (1.0 + 0.5 * (x.hypot(y) / took - 1.0)).clamp(1.0, 2.5)
        } else {
            1.0
        };
        let gain = swept * f64::from(self.pointing.mouse_speed) / 100.0;
        (x * gain, y * gain)
    }

    /// A place on the surface, as shares of its width and height.
    fn share(&self, x: i32, y: i32) -> (f64, f64) {
        let share = |v: i32, axis: Axis| {
            let (min, max) = (f64::from(axis.min), f64::from(axis.max));
            ((f64::from(v) - min) / (max - min + 1.0).max(1.0)).clamp(0.0, 1.0)
        };
        (share(x, self.surface.0), share(y, self.surface.1))
    }

    /// Tell what a touch screen's fingers did.
    fn touches(&mut self, time: u32, events: &mut Vec<InputEvent>) {
        for i in 0..self.slots.len() {
            let slot = self.slots[i];
            let finger = i as u32;
            let now = slot
                .tracking
                .filter(|_| !slot.palm)
                // Without numbers, one finger stays the same one.
                .map(|t| {
                    if self.abilities.slots().is_some() {
                        t
                    } else {
                        0
                    }
                })
                .map(|t| (t, slot.x, slot.y));
            let before = self.told.get(&i).copied();
            if now == before {
                continue;
            }
            // Lifted, or another finger in its place.
            if before.is_some_and(|b| now.is_none_or(|n| n.0 != b.0)) {
                events.push(InputEvent::TouchUp { finger, time });
            }
            let Some(now) = now else {
                self.told.remove(&i);
                continue;
            };
            self.told.insert(i, now);
            let at = self.share(now.1, now.2);
            let output = self.output.clone();
            events.push(if before.is_some_and(|b| b.0 == now.0) {
                InputEvent::TouchMotion {
                    finger,
                    at,
                    output,
                    time,
                }
            } else {
                InputEvent::TouchDown {
                    finger,
                    at,
                    output,
                    time,
                }
            });
        }
    }

    /// The device goes: what is held on it is let go.
    pub fn let_go(&mut self, time: u32, events: &mut Vec<InputEvent>) {
        let mut down = std::mem::take(&mut self.down);
        if let Some(pad) = &mut self.pad {
            pad.let_go(time, events);
            down.retain(|c| is_key(*c));
        }
        events.extend(
            down.into_iter()
                .map(|c| pressed_event(self.told_as(c), false, time)),
        );
        if !std::mem::take(&mut self.told).is_empty() {
            events.push(InputEvent::TouchCancel);
        }
    }
}

fn pressed_event(code: u16, pressed: bool, time: u32) -> InputEvent {
    let button = is_button(code);
    let code = u32::from(code);
    if button {
        InputEvent::Button {
            code,
            pressed,
            time,
        }
    } else {
        InputEvent::Key {
            code,
            pressed,
            time,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    const KEY_A: u16 = 30;

    fn axis(min: i32, max: i32) -> Axis {
        Axis {
            min,
            max,
            ..Axis::default()
        }
    }

    fn mouse() -> Abilities {
        Abilities {
            keys: [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE].into_iter().collect(),
            relative: [REL_X, REL_Y, REL_WHEEL].into_iter().collect(),
            ..Abilities::default()
        }
    }

    fn screen(slots: i32) -> Abilities {
        Abilities {
            keys: [BTN_TOUCH].into_iter().collect(),
            properties: [PROP_DIRECT].into_iter().collect(),
            axes: [
                (ABS_X, axis(0, 99)),
                (ABS_Y, axis(0, 99)),
                (ABS_MT_SLOT, axis(0, slots - 1)),
                (ABS_MT_POSITION_X, axis(0, 99)),
                (ABS_MT_POSITION_Y, axis(0, 99)),
                (ABS_MT_TRACKING_ID, axis(0, 65535)),
            ]
            .into(),
            ..Abilities::default()
        }
    }

    /// Feed reports, 8 ms apart, and collect what they mean.
    fn fed(decoder: &mut Decoder, reports: &[&[(u16, u16, i32)]]) -> Vec<InputEvent> {
        let mut events = Vec::new();
        for (i, report) in reports.iter().enumerate() {
            let time = 1000 + 8 * i as u32;
            for &(kind, code, value) in *report {
                let raw = Raw {
                    time,
                    kind,
                    code,
                    value,
                };
                assert_eq!(decoder.feed(raw, None, &mut events), Next::GoOn);
            }
            decoder.feed(Raw::report(time), None, &mut events);
        }
        events
    }

    fn decoder(abilities: Abilities) -> Decoder {
        Decoder::new(abilities, None).unwrap()
    }

    #[test]
    fn devices_are_told_apart() {
        let role = |a: Abilities| Decoder::new(a, None).map(|d| d.role());
        assert_eq!(role(mouse()), Some(Role::Pointer));
        assert_eq!(role(screen(10)), Some(Role::Touchscreen));
        let keyboard = Abilities {
            keys: (1..120).collect(),
            ..Abilities::default()
        };
        assert_eq!(role(keyboard), Some(Role::Keyboard));
        // A virtual machine's tablet: places, but a mouse's buttons.
        let tablet = Abilities {
            axes: [(ABS_X, axis(0, 0x7fff)), (ABS_Y, axis(0, 0x7fff))].into(),
            ..mouse()
        };
        assert_eq!(role(tablet.clone()), Some(Role::AbsolutePointer));
        let mut touched = tablet.clone();
        touched.keys = [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_TOUCH]
            .into_iter()
            .collect();
        assert_eq!(role(touched), Some(Role::AbsolutePointer));
        let mut pad = screen(5);
        pad.properties = [PROP_BUTTONPAD].into_iter().collect();
        pad.keys = [BTN_TOUCH, BTN_TOOL_FINGER, BTN_LEFT].into_iter().collect();
        assert_eq!(role(pad), Some(Role::Touchpad));
        let mut drawing = tablet;
        drawing.keys = [BTN_TOOL_PEN, BTN_TOUCH, BTN_STYLUS].into_iter().collect();
        drawing.relative = Bits::default();
        assert_eq!(role(drawing), None);
        let gamepad = Abilities {
            keys: [BTN_GAMEPAD].into_iter().collect(),
            axes: [(ABS_X, axis(-128, 127)), (ABS_Y, axis(-128, 127))].into(),
            ..Abilities::default()
        };
        assert_eq!(role(gamepad), None);
        assert_eq!(role(Abilities::default()), None);
    }

    #[test]
    fn a_report_is_the_motion_then_the_buttons_then_the_wheel() {
        let mut d = decoder(mouse());
        let events = fed(
            &mut d,
            &[&[
                (EV_KEY, BTN_LEFT, 1),
                (EV_REL, REL_WHEEL, 1),
                (EV_REL, REL_X, 3),
                (EV_REL, REL_Y, -2),
            ]],
        );
        assert_eq!(
            events,
            [
                InputEvent::Motion {
                    dx: 3.0,
                    dy: -2.0,
                    time: 1000
                },
                InputEvent::Button {
                    code: 0x110,
                    pressed: true,
                    time: 1000
                },
                InputEvent::Scroll {
                    source: AxisSource::Wheel,
                    horizontal: None,
                    vertical: Some((-15.0, Some(-120))),
                    time: 1000
                },
            ],
            "a wheel turned away from the user scrolls up"
        );
    }

    #[test]
    fn a_fine_wheel_is_not_counted_twice() {
        let mut fine = mouse();
        fine.relative = [REL_X, REL_Y, REL_WHEEL, REL_WHEEL_HI_RES]
            .into_iter()
            .collect();
        let events = fed(
            &mut decoder(fine),
            &[&[(EV_REL, REL_WHEEL_HI_RES, -120), (EV_REL, REL_WHEEL, -1)]],
        );
        let [InputEvent::Scroll { vertical, .. }] = events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(vertical, Some((15.0, Some(120))));
    }

    #[test]
    fn a_swept_mouse_goes_further() {
        let far = |x: i32| {
            let events = fed(
                &mut decoder(mouse()),
                &[&[(EV_REL, REL_X, 1)], &[(EV_REL, REL_X, x)]],
            );
            let Some(InputEvent::Motion { dx, .. }) = events.last() else {
                panic!("{events:?}");
            };
            *dx
        };
        assert_eq!(far(4), 4.0);
        assert_eq!(far(16), 24.0, "2 counts a millisecond: half as far again");
        assert_eq!(far(400), 1000.0, "at most 2.5 times");
    }

    /// COMP-026-b: a mouse as fast as chosen, and for the left hand.
    #[test]
    fn a_mouse_is_as_the_user_wants_it() {
        let mut mouse = decoder(mouse());
        mouse.set_pointing(Pointing {
            mouse_speed: 50,
            mouse_acceleration: false,
            ..Pointing::default()
        });
        let events = fed(&mut mouse, &[&[(EV_REL, REL_X, 40)]]);
        assert!(
            matches!(events[..], [InputEvent::Motion { dx, .. }] if dx == 20.0),
            "{events:?}"
        );
        let button = |events: Vec<InputEvent>| match events[..] {
            [InputEvent::Button { code, pressed, .. }] => (code, pressed),
            _ => panic!("{events:?}"),
        };
        let (left, right) = (u32::from(BTN_LEFT), u32::from(BTN_RIGHT));
        let press =
            |mouse: &mut Decoder, on| button(fed(mouse, &[&[(EV_KEY, BTN_LEFT, i32::from(on))]]));
        assert_eq!(press(&mut mouse, true), (left, true));
        // Chosen while a button is down: that one is let go as it was pressed.
        mouse.set_pointing(Pointing {
            left_handed: true,
            ..Pointing::default()
        });
        assert_eq!(press(&mut mouse, false), (left, false));
        assert_eq!(press(&mut mouse, true), (right, true));
        assert_eq!(press(&mut mouse, false), (right, false));
    }

    #[test]
    fn keys_are_told_once_and_let_go_with_the_device() {
        let mut d = decoder(Abilities {
            keys: (1..120).collect(),
            ..Abilities::default()
        });
        let key = |pressed, time| InputEvent::Key {
            code: 30,
            pressed,
            time,
        };
        let events = fed(
            &mut d,
            &[
                &[(EV_KEY, KEY_A, 0)],
                &[(EV_KEY, KEY_A, 1)],
                &[(EV_KEY, KEY_A, 2)],
                &[(EV_KEY, KEY_A, 1)],
            ],
        );
        assert_eq!(events, [key(true, 1008)]);
        let mut events = Vec::new();
        d.let_go(2000, &mut events);
        assert_eq!(events, [key(false, 2000)]);
    }

    #[test]
    fn an_absolute_pointer_says_where_it_is() {
        let mut d = Decoder::new(
            Abilities {
                axes: [(ABS_X, axis(0, 99)), (ABS_Y, axis(100, 199))].into(),
                ..mouse()
            },
            Some("DP-1".into()),
        )
        .unwrap();
        let events = fed(&mut d, &[&[(EV_ABS, ABS_X, 50), (EV_ABS, ABS_Y, 125)], &[]]);
        assert_eq!(
            events,
            [InputEvent::Place {
                at: (0.5, 0.25),
                output: Some("DP-1".into()),
                time: 1000
            }]
        );
    }

    #[test]
    fn fingers_on_a_screen_go_down_move_and_lift() {
        let mut d = decoder(screen(2));
        let events = fed(
            &mut d,
            &[
                &[
                    (EV_ABS, ABS_MT_TRACKING_ID, 7),
                    (EV_ABS, ABS_MT_POSITION_X, 10),
                    (EV_ABS, ABS_MT_POSITION_Y, 20),
                ],
                &[
                    (EV_ABS, ABS_MT_SLOT, 1),
                    (EV_ABS, ABS_MT_TRACKING_ID, 8),
                    (EV_ABS, ABS_MT_SLOT, 0),
                    (EV_ABS, ABS_MT_POSITION_X, 30),
                ],
                // Lifted and down again between two reports: another finger.
                &[(EV_ABS, ABS_MT_TRACKING_ID, 9)],
                &[(EV_ABS, ABS_MT_TRACKING_ID, -1)],
            ],
        );
        let down = |finger, at, time| InputEvent::TouchDown {
            finger,
            at,
            output: None,
            time,
        };
        assert_eq!(
            events,
            [
                down(0, (0.1, 0.2), 1000),
                InputEvent::TouchMotion {
                    finger: 0,
                    at: (0.3, 0.2),
                    output: None,
                    time: 1008
                },
                down(1, (0.0, 0.0), 1008),
                InputEvent::TouchUp {
                    finger: 0,
                    time: 1016
                },
                down(0, (0.3, 0.2), 1016),
                InputEvent::TouchUp {
                    finger: 0,
                    time: 1024
                },
            ]
        );
        let mut events = Vec::new();
        d.let_go(2000, &mut events);
        assert_eq!(events, [InputEvent::TouchCancel], "one finger was left");
    }

    #[test]
    fn lost_events_are_made_up_for() {
        let mut d = decoder(Abilities {
            keys: (1..120).collect(),
            ..Abilities::default()
        });
        fed(&mut d, &[&[(EV_KEY, KEY_A, 1)]]);
        let mut events = Vec::new();
        let raw = |kind, code, value| Raw {
            time: 2000,
            kind,
            code,
            value,
        };
        for r in [raw(EV_SYN, SYN_DROPPED, 0), raw(EV_KEY, 31, 1)] {
            assert_eq!(d.feed(r, None, &mut events), Next::GoOn);
        }
        assert_eq!(d.feed(Raw::report(2000), None, &mut events), Next::Look);
        assert!(events.is_empty(), "nothing of it is trusted");
        // The device is asked: the key is up.
        d.feed(raw(EV_KEY, KEY_A, 0), None, &mut events);
        d.feed(Raw::report(2000), None, &mut events);
        assert_eq!(
            events,
            [InputEvent::Key {
                code: 30,
                pressed: false,
                time: 2000
            }]
        );
    }
}
