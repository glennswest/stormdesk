//! The display arrangement (COMP-002, COMP-015; #7): where each connected monitor sits in the one
//! desktop, at which mode and scale, and which is primary.
//!
//! The arrangement comes from the first of:
//! 1. the user's saved arrangement for exactly the connected monitors,
//! 2. the administrator's default for them,
//! 3. side by side, left to right in connector order, tops aligned, the first primary.
//!
//! Both files have the same form (see [`ArrangementFile`]): a list of arrangements, each placing
//! a set of monitors. A monitor is named by its identity (make, model and serial, as
//! [`Monitor::identity`] gives it) or, where the identity is not known in advance (an
//! administrator's default for a fleet), by its connector.
//!
//! This module is pure: it reads no files and knows nothing of Wayland. The compositor's state
//! applies what it decides.
#![forbid(unsafe_code)]

use serde::Deserialize;

use crate::policy::Rect;

/// A connected monitor, as the backend sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// The connector it is plugged into, e.g. `DP-1`; the output's name.
    pub connector: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// The modes it offers, in physical pixels; the first is its preferred one. Never empty.
    pub modes: Vec<(i32, i32)>,
    /// The scale it starts at where no arrangement gives one.
    pub scale: f64,
}

impl Monitor {
    /// The monitor's identity: the same monitor has it on any connector.
    pub fn identity(&self) -> String {
        [
            self.make.as_str(),
            self.model.as_str(),
            self.serial.as_str(),
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
    }

    fn preferred_mode(&self) -> (i32, i32) {
        self.modes.first().copied().unwrap_or((1920, 1080))
    }
}

/// An arrangements file: `[[arrangement]]` tables, each with `[[arrangement.monitor]]` entries.
///
/// ```toml
/// [[arrangement]]
/// [[arrangement.monitor]]
/// identity = "Maker Model 1234"
/// x = 0
/// y = 0
/// scale = 1.5
/// primary = true
/// [[arrangement.monitor]]
/// connector = "DP-2"
/// x = 2560
/// y = 0
/// width = 3840
/// height = 2160
/// ```
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArrangementFile {
    #[serde(default)]
    pub arrangement: Vec<Arrangement>,
}

impl ArrangementFile {
    pub fn parse(text: &str) -> Result<Self, ArrangementError> {
        let file: Self = toml::from_str(text).map_err(|e| ArrangementError(e.to_string()))?;
        for a in &file.arrangement {
            for p in &a.monitor {
                if p.identity.is_none() && p.connector.is_none() {
                    return Err(ArrangementError(
                        "a monitor needs an identity or a connector".into(),
                    ));
                }
                if p.scale.is_some_and(|s| !(s.is_finite() && s > 0.0)) {
                    return Err(ArrangementError(format!(
                        "scale {:?} is not a positive number",
                        p.scale
                    )));
                }
                if p.width.is_some() != p.height.is_some() {
                    return Err(ArrangementError(
                        "a mode needs both width and height".into(),
                    ));
                }
            }
        }
        Ok(file)
    }
}

/// An arrangements file that could not be read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("display arrangement: {0}")]
pub struct ArrangementError(pub String);

/// One arrangement: where each of a set of monitors goes.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arrangement {
    #[serde(default)]
    pub monitor: Vec<Placement>,
}

/// One monitor's place in an arrangement, in logical pixels.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub identity: Option<String>,
    pub connector: Option<String>,
    pub x: i32,
    pub y: i32,
    pub scale: Option<f64>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    #[serde(default)]
    pub primary: bool,
}

impl Placement {
    fn names(&self, m: &Monitor) -> bool {
        match (&self.identity, &self.connector) {
            (Some(id), _) => *id == m.identity(),
            (None, Some(c)) => *c == m.connector,
            (None, None) => false,
        }
    }
}

/// Where an arrangement came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    User,
    Administrator,
    SideBySide,
}

/// A change the compositor makes to a monitor on top of the arrangement, until the set of
/// connected monitors changes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Override {
    pub scale: Option<f64>,
    pub mode: Option<(i32, i32)>,
}

/// One output as arranged.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputLayout {
    pub connector: String,
    /// Physical pixels.
    pub mode: (i32, i32),
    pub scale: f64,
    /// Logical pixels: the output's top left in the desktop.
    pub position: (i32, i32),
    pub primary: bool,
}

impl OutputLayout {
    /// The output's area in the desktop, in logical pixels.
    pub fn rect(&self) -> Rect {
        let (w, h) = logical_size(self.mode, self.scale);
        Rect::new(self.position.0, self.position.1, w, h)
    }
}

/// A mode's size in logical pixels at `scale`, rounded up as the output's geometry is.
pub fn logical_size(mode: (i32, i32), scale: f64) -> (i32, i32) {
    let s = if scale > 0.0 { scale } else { 1.0 };
    (
        (f64::from(mode.0) / s).ceil() as i32,
        (f64::from(mode.1) / s).ceil() as i32,
    )
}

/// The arrangement for `monitors` (in connector order), with `overrides` (by connector) applied.
pub fn resolve(
    monitors: &[Monitor],
    user: &[Arrangement],
    admin: &[Arrangement],
    overrides: &[(String, Override)],
) -> (Vec<OutputLayout>, Source) {
    let override_of = |c: &str| {
        overrides
            .iter()
            .find(|(name, _)| name == c)
            .map(|(_, o)| *o)
            .unwrap_or_default()
    };
    let found = matching(monitors, user)
        .map(|a| (a, Source::User))
        .or_else(|| matching(monitors, admin).map(|a| (a, Source::Administrator)));
    let Some((placements, source)) = found else {
        return (side_by_side(monitors, &override_of), Source::SideBySide);
    };
    let mut layout: Vec<OutputLayout> = monitors
        .iter()
        .zip(placements)
        .map(|(m, p)| {
            let o = override_of(&m.connector);
            let saved = p.width.zip(p.height).filter(|mode| m.modes.contains(mode));
            OutputLayout {
                connector: m.connector.clone(),
                mode: o.mode.or(saved).unwrap_or_else(|| m.preferred_mode()),
                scale: o.scale.or(p.scale).unwrap_or(m.scale),
                position: (p.x, p.y),
                primary: p.primary,
            }
        })
        .collect();
    if !layout.iter().any(|l| l.primary)
        && let Some(first) = layout.first_mut()
    {
        first.primary = true;
    }
    // One primary only: the first marked.
    let mut seen = false;
    for l in &mut layout {
        let first = l.primary && !seen;
        seen |= l.primary;
        l.primary = first;
    }
    (layout, source)
}

/// The first arrangement that places exactly `monitors`, as each monitor's placement.
fn matching<'a>(
    monitors: &[Monitor],
    arrangements: &'a [Arrangement],
) -> Option<Vec<&'a Placement>> {
    arrangements.iter().find_map(|a| {
        if a.monitor.len() != monitors.len() {
            return None;
        }
        let mut used = vec![false; a.monitor.len()];
        let mut out = Vec::with_capacity(monitors.len());
        for m in monitors {
            let i = (0..a.monitor.len()).find(|&i| !used[i] && a.monitor[i].names(m))?;
            used[i] = true;
            out.push(&a.monitor[i]);
        }
        Some(out)
    })
}

fn side_by_side(monitors: &[Monitor], override_of: &dyn Fn(&str) -> Override) -> Vec<OutputLayout> {
    let mut x = 0;
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let o = override_of(&m.connector);
            let mode = o.mode.unwrap_or_else(|| m.preferred_mode());
            let scale = o.scale.unwrap_or(m.scale);
            let layout = OutputLayout {
                connector: m.connector.clone(),
                mode,
                scale,
                position: (x, 0),
                primary: i == 0,
            };
            x += logical_size(mode, scale).0;
            layout
        })
        .collect()
}

/// COMP-015: where the pointer goes when moved from `from` to `p`. Inside an output it is there;
/// anywhere else (past an outer edge, or into a gap between outputs) it stops at the edge of the
/// output it came from, or where it came from no output (outputs changed under it), at the
/// nearest point of one. `None` when there are no outputs.
pub fn clamp_point(
    outputs: &[Rect],
    from: Option<(f64, f64)>,
    p: (f64, f64),
) -> Option<(f64, f64)> {
    if outputs.iter().any(|r| r.contains(p)) {
        return Some(p);
    }
    let clamp = |r: &Rect| {
        // The right and bottom edges are outside the output: stop just short of them.
        (
            p.0.clamp(f64::from(r.x), f64::from(r.x + r.w) - 1.0),
            p.1.clamp(f64::from(r.y), f64::from(r.y + r.h) - 1.0),
        )
    };
    let came_from = from.and_then(|f| outputs.iter().find(|r| r.w > 0 && r.h > 0 && r.contains(f)));
    if let Some(r) = came_from {
        return Some(clamp(r));
    }
    outputs
        .iter()
        .filter(|r| r.w > 0 && r.h > 0)
        .map(|r| {
            let (x, y) = clamp(r);
            let d = (x - p.0).powi(2) + (y - p.1).powi(2);
            (d, (x, y))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, q)| q)
}

/// The area two rectangles share.
pub fn overlap(a: Rect, b: Rect) -> i64 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w <= 0 || h <= 0 {
        0
    } else {
        i64::from(w) * i64::from(h)
    }
}

/// The output `r` is on: the one it overlaps most, else the nearest to its centre. `None` when
/// there are no outputs.
pub fn output_for(outputs: &[Rect], r: Rect) -> Option<usize> {
    let best = outputs
        .iter()
        .enumerate()
        .map(|(i, o)| (overlap(*o, r), i))
        .max_by_key(|(area, i)| (*area, std::cmp::Reverse(*i)))?;
    if best.0 > 0 {
        return Some(best.1);
    }
    let centre = (
        f64::from(r.x) + f64::from(r.w) / 2.0,
        f64::from(r.y) + f64::from(r.h) / 2.0,
    );
    outputs
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let x = centre.0.clamp(f64::from(o.x), f64::from(o.x + o.w));
            let y = centre.1.clamp(f64::from(o.y), f64::from(o.y + o.h));
            ((x - centre.0).powi(2) + (y - centre.1).powi(2), i)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, i)| i)
}

/// Where a window of geometry `r` goes so that it lies within `area` (an output's usable area):
/// unchanged if it does already, else moved the least that brings it in. A window larger than the
/// area keeps its top left at the area's.
pub fn fit_into(r: Rect, area: Rect) -> (i32, i32) {
    let x = r.x.min(area.x + area.w - r.w).max(area.x);
    let y = r.y.min(area.y + area.h - r.h).max(area.y);
    (x, y)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn monitor(connector: &str, serial: &str, mode: (i32, i32)) -> Monitor {
        Monitor {
            connector: connector.into(),
            make: "Maker".into(),
            model: "Model".into(),
            serial: serial.into(),
            modes: vec![mode, (1280, 720)],
            scale: 1.0,
        }
    }

    #[test]
    fn identity_is_make_model_serial() {
        assert_eq!(monitor("DP-1", "42", (1, 1)).identity(), "Maker Model 42");
        let mut m = monitor("DP-1", "", (1, 1));
        m.model.clear();
        assert_eq!(m.identity(), "Maker");
    }

    #[test]
    fn without_an_arrangement_monitors_go_side_by_side_in_connector_order() {
        let ms = [
            monitor("DP-1", "a", (2560, 1440)),
            monitor("DP-2", "b", (1920, 1080)),
            monitor("HDMI-1", "c", (3840, 2160)),
        ];
        let o = [(
            "DP-1".to_string(),
            Override {
                scale: Some(2.0),
                mode: None,
            },
        )];
        let (layout, source) = resolve(&ms, &[], &[], &o);
        assert_eq!(source, Source::SideBySide);
        let at: Vec<_> = layout.iter().map(|l| (l.position, l.primary)).collect();
        assert_eq!(at, [((0, 0), true), ((1280, 0), false), ((3200, 0), false)]);
        assert_eq!(layout[0].rect(), Rect::new(0, 0, 1280, 720));
    }

    #[test]
    fn the_users_arrangement_wins_over_the_administrators() {
        let ms = [
            monitor("DP-1", "a", (1920, 1080)),
            monitor("DP-2", "b", (1920, 1080)),
        ];
        let user = ArrangementFile::parse(
            r#"
            [[arrangement]]
            [[arrangement.monitor]]
            identity = "Maker Model b"
            x = 0
            y = 0
            scale = 1.25
            primary = true
            [[arrangement.monitor]]
            identity = "Maker Model a"
            x = 1536
            y = 100
            width = 1280
            height = 720
            "#,
        )
        .unwrap();
        let admin = ArrangementFile::parse(
            r#"
            [[arrangement]]
            [[arrangement.monitor]]
            connector = "DP-1"
            x = 0
            y = 0
            [[arrangement.monitor]]
            connector = "DP-2"
            x = 0
            y = -1080
            "#,
        )
        .unwrap();
        let (layout, source) = resolve(&ms, &user.arrangement, &admin.arrangement, &[]);
        assert_eq!(source, Source::User);
        assert_eq!(layout[0].connector, "DP-1");
        assert_eq!(
            (layout[0].position, layout[0].mode),
            ((1536, 100), (1280, 720))
        );
        assert!(!layout[0].primary);
        assert_eq!((layout[1].position, layout[1].scale), ((0, 0), 1.25));
        assert!(layout[1].primary);

        // COMP-015-c: no saved arrangement for these monitors, so the administrator's default
        // puts the second above the first.
        let other = [
            monitor("DP-1", "x", (1920, 1080)),
            monitor("DP-2", "y", (1920, 1080)),
        ];
        let (layout, source) = resolve(&other, &user.arrangement, &admin.arrangement, &[]);
        assert_eq!(source, Source::Administrator);
        assert_eq!(layout[1].position, (0, -1080));
        assert!(
            layout[0].primary,
            "the first is primary where none is marked"
        );
    }

    #[test]
    fn an_arrangement_applies_only_to_exactly_its_monitors() {
        let user = ArrangementFile::parse(
            r#"
            [[arrangement]]
            [[arrangement.monitor]]
            identity = "Maker Model a"
            x = 500
            y = 0
            "#,
        )
        .unwrap();
        let two = [
            monitor("DP-1", "a", (1920, 1080)),
            monitor("DP-2", "b", (1920, 1080)),
        ];
        assert_eq!(
            resolve(&two, &user.arrangement, &[], &[]).1,
            Source::SideBySide
        );
        let one = [monitor("DP-3", "a", (1920, 1080))];
        let (layout, source) = resolve(&one, &user.arrangement, &[], &[]);
        assert_eq!((source, layout[0].position), (Source::User, (500, 0)));
    }

    #[test]
    fn a_mode_the_monitor_lacks_falls_back_to_its_preferred() {
        let user = ArrangementFile::parse(
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"DP-1\"\nx = 0\ny = 0\nwidth = 7680\nheight = 4320\n",
        )
        .unwrap();
        let (layout, _) = resolve(
            &[monitor("DP-1", "a", (1920, 1080))],
            &user.arrangement,
            &[],
            &[],
        );
        assert_eq!(layout[0].mode, (1920, 1080));
    }

    #[test]
    fn bad_files_are_refused() {
        for text in [
            "[[arrangement]]\n[[arrangement.monitor]]\nx = 0\ny = 0\n",
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\nscale = 0.0\n",
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\nwidth = 5\n",
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\ncolour = 1\n",
            "nonsense",
        ] {
            assert!(ArrangementFile::parse(text).is_err(), "{text}");
        }
        assert_eq!(
            ArrangementFile::parse("").unwrap(),
            ArrangementFile::default()
        );
    }

    #[test]
    fn the_pointer_crosses_shared_edges_and_stops_at_outer_ones() {
        // COMP-015-a: two 1920×1080 outputs side by side.
        let outputs = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        let from = Some((1900.0, 500.0));
        assert_eq!(
            clamp_point(&outputs, from, (1925.0, 500.0)),
            Some((1925.0, 500.0))
        );
        let from = Some((3800.0, 500.0));
        assert_eq!(
            clamp_point(&outputs, from, (4000.0, 500.0)),
            Some((3839.0, 500.0))
        );
        assert_eq!(clamp_point(&outputs, None, (-5.0, -5.0)), Some((0.0, 0.0)));
        // Different heights: moving down off the shorter output, the pointer stops at its
        // bottom edge rather than jumping onto its neighbour.
        let outputs = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1280, 720)];
        let from = Some((2000.0, 700.0));
        assert_eq!(
            clamp_point(&outputs, from, (2000.0, 900.0)),
            Some((2000.0, 719.0))
        );
        // With nowhere it came from, the nearest point of an output.
        assert_eq!(
            clamp_point(&outputs, None, (2000.0, 900.0)),
            Some((1919.0, 900.0))
        );
        assert_eq!(clamp_point(&[], None, (1.0, 1.0)), None);
    }

    #[test]
    fn a_window_belongs_to_the_output_it_overlaps_most() {
        let outputs = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        assert_eq!(output_for(&outputs, Rect::new(1800, 0, 400, 300)), Some(1));
        assert_eq!(output_for(&outputs, Rect::new(1700, 0, 400, 300)), Some(0));
        assert_eq!(output_for(&outputs, Rect::new(5000, 50, 400, 300)), Some(1));
        assert_eq!(output_for(&[], Rect::new(0, 0, 1, 1)), None);
    }

    #[test]
    fn windows_are_fitted_into_an_area() {
        let area = Rect::new(0, 0, 853, 533);
        assert_eq!(fit_into(Rect::new(586, 334, 308, 232), area), (545, 301));
        assert_eq!(fit_into(Rect::new(10, 10, 100, 100), area), (10, 10));
        assert_eq!(fit_into(Rect::new(-50, 600, 1000, 100), area), (0, 433));
    }
}
