//! A touchpad (COMP-022): one finger points, two scroll, and pressing the pad clicks: with one
//! finger the left button, with two the right, with three the middle. A short touch does the same
//! (COMP-026), and a finger that comes back right after such a touch drags.
#![forbid(unsafe_code)]

use smithay::backend::input::AxisSource;

use stormdesk_proto::ipc::Pointing;

use super::InputEvent;
use super::decode::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::backend::ioctl::evdev::Axis;

/// How far the pointer goes, or the content under two fingers, for a millimetre, in pixels.
const REACH: f64 = 10.0;
/// The width of a pad that does not say how large it is, in millimetres.
const USUAL_WIDTH: f64 = 100.0;
/// How far two fingers go before it is scrolling, in millimetres: resting ones tremble.
const SCROLLS: f64 = 1.0;

/// A touch that is to click is not longer than this, in milliseconds, from the first finger's landing
/// to the last one's lifting.
const TAPS_WITHIN: u32 = 200;
/// Nor does a finger go further than this in it, in millimetres.
const TAP_WANDERS: f64 = 1.5;
/// How long after a touch that clicked, in milliseconds, a finger that lands drags. The button is let go
/// only then: a client must not take the click and the drag for two clicks.
pub const TAP_DRAGS: u32 = 200;

/// What a pad reports.
#[derive(Debug, Clone, Copy)]
pub struct Pad<'a> {
    /// The fingers followed: number and place.
    pub fingers: &'a [(i32, i32, i32)],
    /// How many there are, which may be more.
    pub count: usize,
    /// The buttons that changed.
    pub buttons: &'a [(u16, bool)],
    /// The user is typing.
    pub typing: bool,
    pub time: u32,
}

/// What the fingers are doing.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Doing {
    /// None, or too many to mean anything.
    Nothing,
    Pointing,
    /// Two fingers that went this far, in millimetres.
    Resting((f64, f64)),
    /// Scrolling, across and down as far as each was told.
    Scrolling {
        across: bool,
        down: bool,
    },
    /// They landed while the user typed: nothing until they lift.
    Ignored,
}

/// A touch that may be to click.
#[derive(Debug)]
struct Tap {
    since: u32,
    /// Where each finger landed.
    landed: Vec<(i32, i32, i32)>,
    /// The most fingers there were.
    most: usize,
}

#[derive(Debug)]
pub struct Touchpad {
    /// The pad itself is the button.
    is_button: bool,
    /// Millimetres a unit, across and down.
    unit: (f64, f64),
    before: Vec<(i32, i32, i32)>,
    count: usize,
    doing: Doing,
    time: u32,
    /// The buttons down: the device's, and what they were told as.
    down: Vec<(u16, u16)>,
    tap: Option<Tap>,
    /// When a touch pressed the left button, which is not let go yet.
    held: Option<u32>,
    pointing: Pointing,
}

impl Touchpad {
    /// How long after a key, in milliseconds, a finger that lands is a typing hand's.
    pub const TYPING: u32 = 300;

    pub fn new(is_button: bool, (x, y): (Axis, Axis)) -> Self {
        let width = f64::from(x.max.saturating_sub(x.min).max(1));
        let unit = |axis: Axis| {
            if axis.resolution > 0 {
                1.0 / f64::from(axis.resolution)
            } else {
                USUAL_WIDTH / width
            }
        };
        Self {
            is_button,
            unit: (unit(x), unit(y)),
            before: Vec::new(),
            count: 0,
            doing: Doing::Nothing,
            time: 0,
            down: Vec::new(),
            tap: None,
            held: None,
            pointing: Pointing::default(),
        }
    }

    pub fn set_pointing(&mut self, pointing: Pointing) {
        self.pointing = pointing;
    }

    /// How far a finger moves the pointer, against the usual.
    fn pace(&self) -> f64 {
        f64::from(self.pointing.touchpad_speed) / 100.0
    }

    pub fn report(&mut self, pad: &Pad<'_>, events: &mut Vec<InputEvent>) {
        let took = f64::from(pad.time.wrapping_sub(self.time).clamp(1, 50));
        self.time = pad.time;
        let went = self.went(pad.fingers);
        let (lands, lifts) = (
            self.count == 0 && pad.count > 0,
            self.count > 0 && pad.count == 0,
        );
        // One finger drags; anything else is something else.
        let late = self
            .held
            .is_some_and(|since| pad.time.wrapping_sub(since) > TAP_DRAGS);
        if pad.count > 1 || !pad.buttons.is_empty() || (lands && (pad.typing || late)) {
            self.release(pad.time, events);
        }
        // Another number of fingers does something else.
        if pad.count != self.count {
            self.stop(pad.time, events);
            let ignored = self.doing == Doing::Ignored || (self.count == 0 && pad.typing);
            self.doing = match pad.count {
                0 => Doing::Nothing,
                _ if ignored => Doing::Ignored,
                1 => Doing::Pointing,
                2 => Doing::Resting((0.0, 0.0)),
                _ => Doing::Nothing,
            };
            self.count = pad.count;
        } else if self.down.is_empty() || self.doing == Doing::Ignored {
            self.go_on(&went, took, pad.time, events);
        } else if let Some((x, y)) = went.iter().copied().max_by(|a, b| {
            let far = |d: &(f64, f64)| d.0.hypot(d.1);
            far(a).total_cmp(&far(b))
        }) {
            // Something is held: the finger that moves drags it, the others hold the button.
            self.stop(pad.time, events);
            point((x, y), took, self.pace(), pad.time, events);
        }
        if lifts {
            self.release(pad.time, events);
        }
        self.tap(pad, events);
        self.before = pad.fingers.to_vec();
        for &(code, pressed) in pad.buttons {
            self.button(code, pressed, pad.time, events);
        }
    }

    /// Click for a touch that was short and stayed where it was.
    fn tap(&mut self, pad: &Pad<'_>, events: &mut Vec<InputEvent>) {
        if !self.pointing.tap_to_click
            || !pad.buttons.is_empty()
            || !self.down.is_empty()
            || matches!(self.doing, Doing::Ignored | Doing::Scrolling { .. })
        {
            self.tap = None;
            return;
        }
        if pad.count > 0 {
            if self.before.is_empty() {
                self.tap = Some(Tap {
                    since: pad.time,
                    landed: Vec::new(),
                    most: 0,
                });
            }
            let Some(tap) = &mut self.tap else {
                return;
            };
            tap.most = tap.most.max(pad.count);
            let mut stays = true;
            for &(id, x, y) in pad.fingers {
                match tap.landed.iter().find(|l| l.0 == id) {
                    Some(&(_, lx, ly)) => {
                        let across = (f64::from(x) - f64::from(lx)) * self.unit.0;
                        let down = (f64::from(y) - f64::from(ly)) * self.unit.1;
                        stays &= across.hypot(down) <= TAP_WANDERS;
                    }
                    None => tap.landed.push((id, x, y)),
                }
            }
            if !stays {
                self.tap = None;
            }
            return;
        }
        let Some(tap) = self.tap.take() else {
            return;
        };
        let button = match tap.most {
            1 => BTN_LEFT,
            2 => BTN_RIGHT,
            3 => BTN_MIDDLE,
            _ => return,
        };
        if pad.time.wrapping_sub(tap.since) > TAPS_WITHIN {
            return;
        }
        if button == BTN_LEFT {
            self.held = Some(pad.time);
            events.push(InputEvent::Button {
                code: button.into(),
                pressed: true,
                time: pad.time,
            });
        } else {
            events.extend([true, false].map(|pressed| InputEvent::Button {
                code: button.into(),
                pressed,
                time: pad.time,
            }));
        }
    }

    /// Whether a touch holds the button and no finger is there: [`Self::settle`] is due once
    /// [`TAP_DRAGS`] has passed.
    pub fn waits(&self) -> bool {
        self.held.is_some() && self.count == 0
    }

    /// No finger came back to drag: the click ends.
    pub fn settle(&mut self, events: &mut Vec<InputEvent>) {
        if self.waits() {
            self.release(self.time.wrapping_add(TAP_DRAGS), events);
        }
    }

    /// Let go of the button that a touch pressed.
    fn release(&mut self, time: u32, events: &mut Vec<InputEvent>) {
        if self.held.take().is_some() {
            events.push(InputEvent::Button {
                code: BTN_LEFT.into(),
                pressed: false,
                time,
            });
        }
    }

    /// How far each finger that was there before went, in millimetres.
    fn went(&self, fingers: &[(i32, i32, i32)]) -> Vec<(f64, f64)> {
        fingers
            .iter()
            .filter_map(|(id, x, y)| {
                let (_, bx, by) = self.before.iter().find(|b| b.0 == *id)?;
                Some((
                    (f64::from(*x) - f64::from(*bx)) * self.unit.0,
                    (f64::from(*y) - f64::from(*by)) * self.unit.1,
                ))
            })
            .collect()
    }

    fn go_on(&mut self, went: &[(f64, f64)], took: f64, time: u32, events: &mut Vec<InputEvent>) {
        if went.is_empty() {
            return;
        }
        let n = went.len() as f64;
        let mean = went
            .iter()
            .fold((0.0, 0.0), |a, d| (a.0 + d.0 / n, a.1 + d.1 / n));
        match self.doing {
            Doing::Pointing => point(mean, took, self.pace(), time, events),
            Doing::Resting(sum) => {
                let sum = (sum.0 + mean.0, sum.1 + mean.1);
                // Only the axes meant: a hand does not move quite straight.
                let across = sum.0.abs() >= SCROLLS;
                let down = sum.1.abs() >= SCROLLS;
                self.doing = if across || down {
                    Doing::Scrolling { across, down }
                } else {
                    Doing::Resting(sum)
                };
            }
            Doing::Scrolling { across, down } => {
                // Down is further on, as with a wheel, or the content goes with the fingers.
                let reach = if self.pointing.natural_scroll {
                    -REACH
                } else {
                    REACH
                };
                let far = |on: bool, d: f64| (on && d != 0.0).then_some((d * reach, None));
                let (horizontal, vertical) = (far(across, mean.0), far(down, mean.1));
                if horizontal.is_some() || vertical.is_some() {
                    events.push(InputEvent::Scroll {
                        source: AxisSource::Finger,
                        horizontal,
                        vertical,
                        time,
                    });
                }
            }
            Doing::Nothing | Doing::Ignored => {}
        }
    }

    /// End a scroll: clients that glide on begin when they hear it.
    fn stop(&mut self, time: u32, events: &mut Vec<InputEvent>) {
        if let Doing::Scrolling { across, down } = self.doing {
            let end = |on: bool| on.then_some((0.0, None));
            events.push(InputEvent::Scroll {
                source: AxisSource::Finger,
                horizontal: end(across),
                vertical: end(down),
                time,
            });
            self.doing = Doing::Resting((0.0, 0.0));
        }
    }

    fn button(&mut self, code: u16, pressed: bool, time: u32, events: &mut Vec<InputEvent>) {
        let told = if pressed {
            let told = match (self.is_button && code == BTN_LEFT, self.count) {
                (true, 2) => BTN_RIGHT,
                (true, 3) => BTN_MIDDLE,
                _ => code,
            };
            self.down.push((code, told));
            told
        } else {
            let Some(i) = self.down.iter().position(|(c, _)| *c == code) else {
                return;
            };
            self.down.remove(i).1
        };
        events.push(InputEvent::Button {
            code: told.into(),
            pressed,
            time,
        });
    }

    /// The device goes.
    pub fn let_go(&mut self, time: u32, events: &mut Vec<InputEvent>) {
        self.stop(time, events);
        self.release(time, events);
        for (_, told) in std::mem::take(&mut self.down) {
            events.push(InputEvent::Button {
                code: told.into(),
                pressed: false,
                time,
            });
        }
        self.before.clear();
        self.count = 0;
        self.tap = None;
        self.doing = Doing::Nothing;
    }
}

/// Move the pointer for a finger that went `by` millimetres in `took` milliseconds: up to three
/// times as far for a fast one, half as far for one that aims, at the user's `pace`.
fn point(by: (f64, f64), took: f64, pace: f64, time: u32, events: &mut Vec<InputEvent>) {
    if by == (0.0, 0.0) {
        return;
    }
    // Millimetres a second.
    let speed = by.0.hypot(by.1) / took * 1000.0;
    let reach = REACH * pace * (0.5 + speed / 100.0).clamp(0.5, 3.0);
    events.push(InputEvent::Motion {
        dx: by.0 * reach,
        dy: by.1 * reach,
        time,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pad of 100 × 60 mm, 10 units a millimetre.
    fn pad() -> Touchpad {
        let axis = |max| Axis {
            max,
            resolution: 10,
            ..Axis::default()
        };
        let mut pad = Touchpad::new(true, (axis(1000), axis(600)));
        // The tests of COMP-022 lift fingers at once.
        pad.set_pointing(Pointing {
            tap_to_click: false,
            ..Pointing::default()
        });
        pad
    }

    struct Hand {
        pad: Touchpad,
        time: u32,
        typing: bool,
    }

    impl Hand {
        fn new() -> Self {
            Self {
                pad: pad(),
                time: 1000,
                typing: false,
            }
        }

        fn does(
            &mut self,
            fingers: &[(i32, i32, i32)],
            buttons: &[(u16, bool)],
        ) -> Vec<InputEvent> {
            self.time += 10;
            let mut events = Vec::new();
            self.pad.report(
                &Pad {
                    fingers,
                    count: fingers.len(),
                    buttons,
                    typing: self.typing,
                    time: self.time,
                },
                &mut events,
            );
            events
        }
    }

    #[test]
    fn one_finger_points_from_where_it_lands() {
        let mut hand = Hand::new();
        assert!(hand.does(&[(1, 500, 300)], &[]).is_empty());
        // 1 mm in 10 ms: 100 mm a second, 1.5 times the reach.
        assert_eq!(
            hand.does(&[(1, 510, 300)], &[]),
            [InputEvent::Motion {
                dx: 15.0,
                dy: 0.0,
                time: 1020
            }]
        );
        assert!(hand.does(&[], &[]).is_empty());
        assert!(hand.does(&[(2, 100, 100)], &[]).is_empty(), "no jump");
    }

    #[test]
    fn two_fingers_scroll_and_say_when_they_stop() {
        let mut hand = Hand::new();
        hand.does(&[(1, 400, 300), (2, 600, 300)], &[]);
        assert!(
            hand.does(&[(1, 400, 305), (2, 600, 305)], &[]).is_empty(),
            "half a millimetre is a tremble"
        );
        hand.does(&[(1, 400, 315), (2, 600, 315)], &[]);
        let scroll = |far, time| InputEvent::Scroll {
            source: AxisSource::Finger,
            horizontal: None,
            vertical: Some((far, None)),
            time,
        };
        assert_eq!(
            hand.does(&[(1, 401, 335), (2, 601, 335)], &[]),
            [scroll(20.0, 1040)],
            "2 mm down, and not across"
        );
        assert_eq!(hand.does(&[(1, 401, 335)], &[]), [scroll(0.0, 1050)]);
    }

    #[test]
    fn pressing_the_pad_clicks_by_fingers() {
        for (fingers, button) in [(1, BTN_LEFT), (2, BTN_RIGHT), (3, BTN_MIDDLE)] {
            let mut hand = Hand::new();
            let on: Vec<_> = (0..fingers).map(|i| (i, 300 + 100 * i, 300)).collect();
            hand.does(&on, &[]);
            let click = |pressed, time| InputEvent::Button {
                code: button.into(),
                pressed,
                time,
            };
            assert_eq!(hand.does(&on, &[(BTN_LEFT, true)]), [click(true, 1020)]);
            // Lifted one by one, it is the same button that is let go.
            hand.does(&[], &[]);
            assert_eq!(hand.does(&[], &[(BTN_LEFT, false)]), [click(false, 1040)]);
        }
    }

    /// COMP-026-a: a short touch clicks by its fingers; a long one, one that goes somewhere, a scroll,
    /// and a press of the pad do not click besides.
    #[test]
    fn a_short_touch_clicks() {
        let tapping = || {
            let mut hand = Hand::new();
            hand.pad.set_pointing(Pointing::default());
            hand
        };
        let clicks = |events: &[InputEvent]| -> Vec<(u32, bool)> {
            events
                .iter()
                .filter_map(|e| match e {
                    InputEvent::Button { code, pressed, .. } => Some((*code, *pressed)),
                    _ => None,
                })
                .collect()
        };
        for (fingers, button) in [(1, BTN_LEFT), (2, BTN_RIGHT), (3, BTN_MIDDLE)] {
            let mut hand = tapping();
            let on: Vec<_> = (0..fingers).map(|i| (i, 300 + 100 * i, 300)).collect();
            // They land one by one, and lift one by one.
            for n in 1..=on.len() {
                assert!(clicks(&hand.does(&on[..n], &[])).is_empty());
            }
            for n in (1..on.len()).rev() {
                assert!(clicks(&hand.does(&on[..n], &[])).is_empty());
            }
            let button = u32::from(button);
            let mut events = hand.does(&[], &[]);
            // One that may become a drag is let go a moment later.
            assert_eq!(hand.pad.waits(), fingers == 1);
            hand.pad.settle(&mut events);
            assert_eq!(clicks(&events), [(button, true), (button, false)]);
            assert!(!hand.pad.waits());
        }
        let four: Vec<_> = (0..4).map(|i| (i, 300 + 100 * i, 300)).collect();
        let mut hand = tapping();
        hand.does(&four, &[]);
        assert!(hand.does(&[], &[]).is_empty());
        // Long.
        hand.does(&[(9, 300, 300)], &[]);
        hand.time += TAPS_WITHIN;
        assert!(hand.does(&[], &[]).is_empty());
        // Two millimetres, and back.
        hand.does(&[(10, 300, 300)], &[]);
        hand.does(&[(10, 320, 300)], &[]);
        hand.does(&[(10, 300, 300)], &[]);
        assert!(hand.does(&[], &[]).is_empty());
        // Pressed.
        hand.does(&[(11, 300, 300)], &[(BTN_LEFT, true)]);
        hand.does(&[(11, 300, 300)], &[(BTN_LEFT, false)]);
        assert!(hand.does(&[], &[]).is_empty());
        // Typing.
        hand.typing = true;
        hand.does(&[(12, 300, 300)], &[]);
        assert!(hand.does(&[], &[]).is_empty());
    }

    /// COMP-026-d: a finger that comes back right after a touch drags until it lifts; another touch is a
    /// second click; one that comes later, or two, do not drag.
    #[test]
    fn a_touch_and_a_finger_drag() {
        let left = u32::from(BTN_LEFT);
        let after_a_tap = || {
            let mut hand = Hand::new();
            hand.pad.set_pointing(Pointing::default());
            hand.does(&[(1, 300, 300)], &[]);
            let events = hand.does(&[], &[]);
            assert!(
                matches!(events[..], [InputEvent::Button { code, pressed: true, .. }] if code == left)
            );
            hand
        };
        let let_go = |e: &InputEvent| matches!(e, InputEvent::Button { code, pressed: false, .. } if *code == left);
        // A drag: nothing but motion until the finger lifts.
        let mut hand = after_a_tap();
        assert!(hand.does(&[(2, 300, 300)], &[]).is_empty());
        for x in [330, 360] {
            let events = hand.does(&[(2, x, 300)], &[]);
            assert!(
                matches!(events[..], [InputEvent::Motion { .. }]),
                "{events:?}"
            );
        }
        hand.time += 1000;
        let events = hand.does(&[], &[]);
        assert!(events.len() == 1 && let_go(&events[0]), "{events:?}");
        assert!(!hand.pad.waits());
        // Two touches: let go, and pressed again.
        let mut hand = after_a_tap();
        hand.does(&[(2, 300, 300)], &[]);
        let events = hand.does(&[], &[]);
        assert!(
            matches!(events[..], [ref first, InputEvent::Button { pressed: true, .. }] if let_go(first)),
            "{events:?}"
        );
        // Later than a drag begins.
        let mut hand = after_a_tap();
        hand.time += TAP_DRAGS;
        let events = hand.does(&[(2, 300, 300)], &[]);
        assert!(events.len() == 1 && let_go(&events[0]), "{events:?}");
        // Two fingers scroll.
        let mut hand = after_a_tap();
        let events = hand.does(&[(2, 300, 300), (3, 500, 300)], &[]);
        assert!(events.len() == 1 && let_go(&events[0]), "{events:?}");
        // The pad goes.
        let mut hand = after_a_tap();
        let mut events = Vec::new();
        hand.pad.let_go(2000, &mut events);
        assert!(events.len() == 1 && let_go(&events[0]), "{events:?}");
    }

    /// COMP-026-c: the content goes with the fingers, and the pointer at the pace chosen.
    #[test]
    fn a_pad_is_as_the_user_wants_it() {
        let mut hand = Hand::new();
        hand.pad.set_pointing(Pointing {
            natural_scroll: true,
            touchpad_speed: 200,
            tap_to_click: false,
            ..Pointing::default()
        });
        hand.does(&[(1, 500, 300)], &[]);
        assert_eq!(
            hand.does(&[(1, 510, 300)], &[]),
            [InputEvent::Motion {
                dx: 30.0,
                dy: 0.0,
                time: 1020
            }]
        );
        hand.does(&[], &[]);
        hand.does(&[(2, 400, 300), (3, 600, 300)], &[]);
        hand.does(&[(2, 400, 315), (3, 600, 315)], &[]);
        assert_eq!(
            hand.does(&[(2, 400, 335), (3, 600, 335)], &[]),
            [InputEvent::Scroll {
                source: AxisSource::Finger,
                horizontal: None,
                vertical: Some((-20.0, None)),
                time: 1060,
            }]
        );
    }

    #[test]
    fn a_finger_drags_what_another_holds() {
        let mut hand = Hand::new();
        hand.does(&[(1, 300, 500)], &[]);
        hand.does(&[(1, 300, 500)], &[(BTN_LEFT, true)]);
        hand.does(&[(1, 300, 500), (2, 500, 200)], &[]);
        let events = hand.does(&[(1, 300, 500), (2, 510, 200)], &[]);
        assert!(
            matches!(events[..], [InputEvent::Motion { dx, .. }] if dx > 0.0),
            "{events:?}"
        );
    }

    #[test]
    fn a_typing_hand_does_not_point() {
        let mut hand = Hand::new();
        hand.typing = true;
        hand.does(&[(1, 300, 300)], &[]);
        hand.typing = false;
        assert!(
            hand.does(&[(1, 400, 300)], &[]).is_empty(),
            "until it lifts"
        );
        hand.does(&[], &[]);
        hand.does(&[(2, 300, 300)], &[]);
        assert_eq!(hand.does(&[(2, 310, 300)], &[]).len(), 1);
    }

    #[test]
    fn what_is_held_is_let_go_with_the_device() {
        let mut hand = Hand::new();
        hand.does(&[(1, 300, 300), (2, 500, 300)], &[(BTN_LEFT, true)]);
        let mut events = Vec::new();
        hand.pad.let_go(2000, &mut events);
        assert_eq!(
            events,
            [InputEvent::Button {
                code: BTN_RIGHT.into(),
                pressed: false,
                time: 2000
            }]
        );
    }
}
