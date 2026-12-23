//! A touchpad (COMP-022): one finger points, two scroll, and pressing the pad clicks: with one
//! finger the left button, with two the right, with three the middle.
#![forbid(unsafe_code)]

use smithay::backend::input::AxisSource;

use super::InputEvent;
use super::decode::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::backend::ioctl::evdev::Axis;

/// How far the pointer goes, or the content under two fingers, for a millimetre, in pixels.
const REACH: f64 = 10.0;
/// The width of a pad that does not say how large it is, in millimetres.
const USUAL_WIDTH: f64 = 100.0;
/// How far two fingers go before it is scrolling, in millimetres: resting ones tremble.
const SCROLLS: f64 = 1.0;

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
        }
    }

    pub fn report(&mut self, pad: &Pad<'_>, events: &mut Vec<InputEvent>) {
        let took = f64::from(pad.time.wrapping_sub(self.time).clamp(1, 50));
        self.time = pad.time;
        let went = self.went(pad.fingers);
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
            point((x, y), took, pad.time, events);
        }
        self.before = pad.fingers.to_vec();
        for &(code, pressed) in pad.buttons {
            self.button(code, pressed, pad.time, events);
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
            Doing::Pointing => point(mean, took, time, events),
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
                // The content follows the fingers' direction as a wheel's does: down is further on.
                let far = |on: bool, d: f64| (on && d != 0.0).then_some((d * REACH, None));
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
        for (_, told) in std::mem::take(&mut self.down) {
            events.push(InputEvent::Button {
                code: told.into(),
                pressed: false,
                time,
            });
        }
        self.before.clear();
        self.count = 0;
        self.doing = Doing::Nothing;
    }
}

/// Move the pointer for a finger that went `by` millimetres in `took` milliseconds: up to three
/// times as far for a fast one, half as far for one that aims.
fn point(by: (f64, f64), took: f64, time: u32, events: &mut Vec<InputEvent>) {
    if by == (0.0, 0.0) {
        return;
    }
    // Millimetres a second.
    let speed = by.0.hypot(by.1) / took * 1000.0;
    let reach = REACH * (0.5 + speed / 100.0).clamp(0.5, 3.0);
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
        Touchpad::new(true, (axis(1000), axis(600)))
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
