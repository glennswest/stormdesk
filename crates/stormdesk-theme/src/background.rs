//! The desktop background (THEME-008): original, and computed for the size it is shown at.

use crate::{Rgb, Variant};

/// The colours of one variant: the top, the bottom, and the crests of the waves.
struct Colours {
    top: Rgb,
    bottom: Rgb,
    crest: Rgb,
}

const LIGHT: Colours = Colours {
    top: Rgb::hex(0xeef2ef),
    bottom: Rgb::hex(0xb4cfc6),
    crest: Rgb::hex(0xffffff),
};

const DARK: Colours = Colours {
    top: Rgb::hex(0x15181c),
    bottom: Rgb::hex(0x1c3a38),
    crest: Rgb::hex(0x3f8f80),
};

/// A wave: its height at rest and its swell, as parts of the picture's height, how many times it
/// swells across the picture, where it starts, and how strong it is.
struct Wave {
    rest: f32,
    swell: f32,
    times: f32,
    start: f32,
    strength: f32,
}

const WAVES: [Wave; 3] = [
    Wave {
        rest: 0.46,
        swell: 0.10,
        times: 0.80,
        start: 0.05,
        strength: 0.16,
    },
    Wave {
        rest: 0.62,
        swell: 0.08,
        times: 1.05,
        start: 0.42,
        strength: 0.20,
    },
    Wave {
        rest: 0.80,
        swell: 0.06,
        times: 0.70,
        start: 0.71,
        strength: 0.24,
    },
];

/// How fast a wave's colour fades below its crest, for the height of the picture.
const FADE: f32 = 5.0;

/// A background for one size and variant.
#[derive(Debug, Clone)]
pub struct Background {
    size: (u32, u32),
    top: [f32; 3],
    bottom: [f32; 3],
    crest: [f32; 3],
    /// Each column's crests, in pixels from the top, and how much each has faded there for one that
    /// was whole at the top.
    crests: Vec<[(f32, f32); 3]>,
    /// The same fading for each row: a pixel's is the row's divided by the crest's. An exponential
    /// for each pixel and wave would be most of the work.
    faded: Vec<f32>,
}

/// `v` without its whole part, for one that is not negative.
fn part(v: f32) -> f32 {
    v - (v as u32) as f32
}

fn channels(c: Rgb) -> [f32; 3] {
    [c.0, c.1, c.2].map(f32::from)
}

impl Background {
    pub fn new(variant: Variant, size: (u32, u32)) -> Self {
        let size = (size.0.max(1), size.1.max(1));
        let colours = match variant {
            Variant::Light => LIGHT,
            Variant::Dark => DARK,
        };
        let faded = |line: f32| (-FADE * line / size.1 as f32).exp();
        let crests = (0..size.0)
            .map(|x| {
                let across = x as f32 / size.0 as f32;
                WAVES.each_ref().map(|w| {
                    let turn = std::f32::consts::TAU * (across * w.times + w.start);
                    let line = (w.rest + w.swell * turn.sin()) * size.1 as f32;
                    (line, 1.0 / faded(line))
                })
            })
            .collect();
        Self {
            size,
            top: channels(colours.top),
            bottom: channels(colours.bottom),
            crest: channels(colours.crest),
            crests,
            faded: (0..size.1).map(|y| faded(y as f32)).collect(),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The colour at column `x` of row `y`; past the edges, that of the edge.
    pub fn pixel(&self, x: u32, y: u32) -> Rgb {
        let (x, y) = (x.min(self.size.0 - 1), y.min(self.size.1 - 1));
        let (across, down) = (x as f32 / self.size.0 as f32, y as f32 / self.size.1 as f32);
        let fall = down * 0.75 + across * 0.25;
        let mut c = [0.0f32; 3];
        for (c, (top, bottom)) in c.iter_mut().zip(self.top.iter().zip(&self.bottom)) {
            *c = top + (bottom - top) * fall;
        }
        let faded = self.faded[y as usize];
        for (wave, (line, whole)) in WAVES.iter().zip(&self.crests[x as usize]) {
            let below = y as f32 - line;
            if below <= 0.0 {
                continue;
            }
            // Its edge is two pixels soft.
            let edge = (below / 2.0).min(1.0);
            let share = wave.strength * edge * faded * whole;
            for (c, crest) in c.iter_mut().zip(&self.crest) {
                *c += (crest - *c) * share;
            }
        }
        // Rounded up or down by the place, so that slow changes of colour show no bands.
        let place = 0.06711 * x as f32 + 0.005837 * y as f32;
        let dither = part(52.98 * part(place));
        let [r, g, b] = c.map(|c| (c + dither).clamp(0.0, 255.0) as u8);
        Rgb(r, g, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// THEME-008-a.
    #[test]
    fn theme_008_a_backgrounds_are_smooth_and_follow_the_variant() {
        for size in [(1, 1), (640, 480), (300, 900)] {
            let light = Background::new(Variant::Light, size);
            let dark = Background::new(Variant::Dark, size);
            let again = Background::new(Variant::Dark, size);
            for y in 0..size.1 {
                for x in 0..size.0 {
                    let (l, d) = (light.pixel(x, y), dark.pixel(x, y));
                    assert_eq!(d, again.pixel(x, y));
                    assert!(l.luminance() > d.luminance(), "at {x}, {y} of {size:?}");
                }
            }
            for b in [&light, &dark] {
                for y in 1..size.1 {
                    for x in 0..size.0 {
                        let near = |(line, _): &(f32, f32)| (y as f32 - line).abs() < 4.0;
                        if b.crests[x as usize].iter().any(near) {
                            continue;
                        }
                        let (p, q) = (b.pixel(x, y), b.pixel(x, y - 1));
                        let far = [(p.0, q.0), (p.1, q.1), (p.2, q.2)]
                            .iter()
                            .any(|(a, b)| a.abs_diff(*b) > 3);
                        assert!(!far, "{p:?} below {q:?} at {x}, {y} of {size:?}");
                    }
                }
            }
        }
    }
}
