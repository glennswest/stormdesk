//! The display arrangement (COMP-002, COMP-015; #7): where each connected monitor sits in the one
//! desktop, at which mode and scale, and which is primary.
//!
//! The arrangement comes from the first of:
//! 1. the user's saved arrangement for exactly the connected monitors,
//! 2. the administrator's default for them,
//! 3. side by side, left to right in connector order, tops aligned, the first primary.
//!
//! Both files have the same form ([`ArrangementFile`], in `stormdesk_proto::displays`): a list
//! of arrangements, each placing a set of monitors. A monitor is named by its identity (make,
//! model and serial, as [`Monitor::identity`] gives it) or, where the identity is not known in
//! advance (an administrator's default for a fleet), by its connector.
//!
//! This module is pure: it reads no files and knows nothing of Wayland. The compositor's state
//! applies what it decides.
#![forbid(unsafe_code)]

pub use stormdesk_proto::displays::{
    Arrangement, ArrangementError, ArrangementFile, MonitorName, Placement,
};

use crate::policy::Rect;

/// A mode a monitor offers: its size in physical pixels and its refresh rate in millihertz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorMode {
    pub width: i32,
    pub height: i32,
    pub refresh: i32,
}

impl MonitorMode {
    /// The refresh rate a mode given only by its size has: 60 Hz.
    pub const DEFAULT_REFRESH: i32 = 60_000;

    pub fn size(self) -> (i32, i32) {
        (self.width, self.height)
    }
}

impl From<(i32, i32)> for MonitorMode {
    /// A mode of that size at 60 Hz.
    fn from((width, height): (i32, i32)) -> Self {
        Self {
            width,
            height,
            refresh: Self::DEFAULT_REFRESH,
        }
    }
}

/// A connected monitor, as the backend sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// The connector it is plugged into, e.g. `DP-1`; the output's name.
    pub connector: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// The modes it offers; the first is its preferred one. Never empty.
    pub modes: Vec<MonitorMode>,
    /// The scale it starts at where no arrangement gives one.
    pub scale: f64,
}

impl Monitor {
    /// The monitor's identity: the same monitor has it on any connector.
    pub fn identity(&self) -> String {
        stormdesk_proto::displays::identity(&self.make, &self.model, &self.serial)
    }

    fn preferred_mode(&self) -> MonitorMode {
        self.modes
            .first()
            .copied()
            .unwrap_or_else(|| (1920, 1080).into())
    }

    /// The mode a placement saved, if the monitor offers it: the size, and the refresh rate
    /// where one was saved (else the first rate at that size).
    fn saved_mode(&self, p: &Placement) -> Option<MonitorMode> {
        let (w, h) = p.width.zip(p.height)?;
        self.modes
            .iter()
            .find(|m| m.size() == (w, h) && p.refresh.is_none_or(|r| r == m.refresh))
            .copied()
    }
}

/// Where an arrangement came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    User,
    Administrator,
    SideBySide,
}

/// Which of the connected monitors are used, and for what (COMP-027).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Screens {
    /// Each shows a part of the desktop of its own.
    #[default]
    Extend,
    /// All show the same.
    Mirror,
    /// Only those that are plugged in.
    External,
    /// Only the machine's own.
    BuiltIn,
}

impl Screens {
    /// The next choice there is for monitors on these connectors.
    pub fn next(self, connectors: &[String]) -> Self {
        let own = connectors.iter().filter(|c| is_built_in(c)).count();
        match self {
            _ if connectors.len() < 2 => Self::Extend,
            Self::Extend => Self::Mirror,
            Self::Mirror if (1..connectors.len()).contains(&own) => Self::External,
            Self::External => Self::BuiltIn,
            Self::Mirror | Self::BuiltIn => Self::Extend,
        }
    }

    /// Those of `connectors` that have a part of the desktop. The others are dark or show what
    /// one of these does.
    pub fn used(self, connectors: &[String]) -> Vec<String> {
        let source = connectors
            .iter()
            .position(|c| is_built_in(c))
            .unwrap_or_default();
        connectors
            .iter()
            .enumerate()
            .filter(|(i, c)| match self {
                Self::Extend => true,
                Self::Mirror => *i == source,
                Self::External => !is_built_in(c),
                Self::BuiltIn => is_built_in(c),
            })
            .map(|(_, c)| c.clone())
            .collect()
    }
}

/// Whether the monitor on this connector is a part of the machine.
fn is_built_in(connector: &str) -> bool {
    ["eDP-", "LVDS-", "DSI-"]
        .iter()
        .any(|kind| connector.starts_with(kind))
}

/// The scale at which a desktop of `logical` pixels just fits a monitor of `monitor` pixels, and how
/// many it then takes.
pub fn fit(logical: (i32, i32), monitor: (i32, i32)) -> (f64, (i32, i32)) {
    let (w, h) = (f64::from(logical.0.max(1)), f64::from(logical.1.max(1)));
    let scale = (f64::from(monitor.0) / w).min(f64::from(monitor.1) / h);
    let part = |length: f64, most: i32| ((length * scale).round() as i32).clamp(1, most.max(1));
    (scale, (part(w, monitor.0), part(h, monitor.1)))
}

/// A change the compositor makes to a monitor on top of the arrangement, until the set of
/// connected monitors changes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Override {
    pub scale: Option<f64>,
    pub mode: Option<MonitorMode>,
}

/// One output as arranged.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputLayout {
    pub connector: String,
    pub mode: MonitorMode,
    pub scale: f64,
    /// Logical pixels: the output's top left in the desktop.
    pub position: (i32, i32),
    pub primary: bool,
}

impl OutputLayout {
    /// The output's area in the desktop, in logical pixels.
    pub fn rect(&self) -> Rect {
        let (w, h) = logical_size(self.mode.size(), self.scale);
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

/// The scales a monitor can start at, all of them on the Displays page (SET-006).
const SCALES: [f64; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
/// The pixels an inch at which things are drawn as large as they are meant to be.
const DENSITY: f64 = 108.0;
/// A monitor with fewer pixels an inch than this is not scaled.
const DENSE: f64 = 130.0;
/// The logical pixels that a scale leaves at least, along the longer and the shorter side.
const ROOM: (i32, i32) = (800, 600);
/// What some monitors give for their size, which is only their shape.
const SHAPES: [(u32, u32); 6] = [
    (16, 9),
    (16, 10),
    (160, 90),
    (160, 100),
    (1600, 900),
    (1600, 1000),
];

/// COMP-025: the scale for a monitor of `mode` pixels that is `size` millimetres large: the one that
/// brings it nearest to [`DENSITY`]. 1 where the size is not known or cannot be true.
pub fn natural_scale(mode: (i32, i32), size: Option<(u32, u32)>) -> f64 {
    let Some((w, h)) = size.filter(|s| s.0 > 0 && s.1 > 0 && !SHAPES.contains(s)) else {
        return 1.0;
    };
    let across = f64::from(mode.0) * 25.4 / f64::from(w);
    let down = f64::from(mode.1) * 25.4 / f64::from(h);
    let density = (across * down).sqrt();
    // Pixels are square.
    if !(0.7..=1.4).contains(&(across / down)) || density < DENSE {
        return 1.0;
    }
    let roomy = |scale: f64| {
        let (w, h) = logical_size(mode, scale);
        w.max(h) >= ROOM.0 && w.min(h) >= ROOM.1
    };
    let off = |scale: &f64| (scale - density / DENSITY).abs();
    SCALES
        .into_iter()
        .filter(|s| roomy(*s))
        .min_by(|a, b| off(a).total_cmp(&off(b)))
        .unwrap_or(1.0)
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
            let saved = m.saved_mode(p);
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
    let identities: Vec<String> = monitors.iter().map(Monitor::identity).collect();
    let names: Vec<MonitorName<'_>> = monitors
        .iter()
        .zip(&identities)
        .map(|(m, identity)| MonitorName {
            identity,
            connector: &m.connector,
        })
        .collect();
    stormdesk_proto::displays::find(arrangements, &names)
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
            x += logical_size(mode.size(), scale).0;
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
            modes: vec![mode.into(), (1280, 720).into()],
            scale: 1.0,
        }
    }

    /// COMP-027: the choices there are, and who shows the desktop.
    #[test]
    fn screens_are_chosen_in_turn() {
        let names = |n: &[&str]| -> Vec<String> { n.iter().map(|n| (*n).into()).collect() };
        let turn = |c: &[String]| {
            let mut at = Screens::default();
            std::iter::from_fn(|| {
                at = at.next(c);
                (at != Screens::Extend).then_some(at)
            })
            .collect::<Vec<_>>()
        };
        let laptop = names(&["DP-1", "eDP-1"]);
        assert_eq!(
            turn(&laptop),
            [Screens::Mirror, Screens::External, Screens::BuiltIn]
        );
        assert_eq!(turn(&names(&["DP-1", "HDMI-A-1"])), [Screens::Mirror]);
        assert!(turn(&names(&["eDP-1"])).is_empty());
        assert_eq!(Screens::Extend.used(&laptop), laptop);
        assert_eq!(Screens::Mirror.used(&laptop), ["eDP-1"]);
        assert_eq!(Screens::External.used(&laptop), ["DP-1"]);
        assert_eq!(Screens::BuiltIn.used(&laptop), ["eDP-1"]);
        assert_eq!(Screens::Mirror.used(&names(&["DP-1", "DP-2"])), ["DP-1"]);
    }

    #[test]
    fn a_mirrored_desktop_fits_the_monitor() {
        assert_eq!(fit((900, 600), (1920, 1080)), (1.8, (1620, 1080)));
        assert_eq!(fit((1920, 1080), (1920, 1080)), (1.0, (1920, 1080)));
        assert_eq!(fit((1920, 1080), (1280, 1024)).1, (1280, 720));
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
            (layout[0].position, layout[0].mode.size()),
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
        assert_eq!(layout[0].mode.size(), (1920, 1080));
    }

    #[test]
    fn a_saved_refresh_rate_picks_among_modes_of_one_size() {
        let mut m = monitor("DP-1", "a", (2560, 1440));
        m.modes.push(MonitorMode {
            width: 2560,
            height: 1440,
            refresh: 144_000,
        });
        let file = |refresh: &str| {
            ArrangementFile::parse(&format!(
                "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"DP-1\"\nx = 0\ny = 0\n\
                 width = 2560\nheight = 1440\n{refresh}"
            ))
            .unwrap()
            .arrangement
        };
        let at = |user: &[Arrangement]| resolve(std::slice::from_ref(&m), user, &[], &[]).0[0].mode;
        assert_eq!(at(&file("refresh = 144000\n")).refresh, 144_000);
        assert_eq!(at(&file("")).refresh, 60_000);
        // A rate the monitor lacks: its preferred mode.
        assert_eq!(at(&file("refresh = 75000\n")), m.modes[0]);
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

    /// COMP-025-a.
    #[test]
    fn comp_025_a_the_scale_follows_the_monitors_size() {
        for (what, mode, size, scale) in [
            ("a 10 inch tablet", (1800, 1200), Some((210, 140)), 2.0),
            ("the same on its side", (1200, 1800), Some((140, 210)), 2.0),
            ("a 15.6 inch laptop", (1920, 1080), Some((344, 194)), 1.25),
            ("one with four times", (3840, 2160), Some((344, 194)), 2.5),
            ("a 24 inch monitor", (1920, 1080), Some((531, 299)), 1.0),
            ("a 27 inch one, 4K", (3840, 2160), Some((597, 336)), 1.5),
            ("a small screen", (1280, 800), Some((150, 94)), 1.25),
            ("a smaller one", (800, 480), Some((108, 65)), 1.0),
            ("a projector", (1920, 1080), None, 1.0),
            ("no size", (3840, 2160), Some((0, 0)), 1.0),
            ("a shape", (3840, 2160), Some((160, 90)), 1.0),
            ("not square", (3840, 2160), Some((300, 300)), 1.0),
        ] {
            assert_eq!(natural_scale(mode, size), scale, "{what}");
        }
    }

    /// COMP-025: what an arrangement says goes before it.
    #[test]
    fn a_saved_scale_goes_before_the_monitors_own() {
        let mut m = monitor("eDP-1", "1", (1800, 1200));
        m.scale = 2.0;
        let saved = Arrangement {
            monitor: vec![Placement {
                connector: Some("eDP-1".into()),
                scale: Some(1.5),
                ..Placement::default()
            }],
        };
        let monitors = [m];
        let (own, _) = resolve(&monitors, &[], &[], &[]);
        assert_eq!((own[0].scale, own[0].rect().w), (2.0, 900));
        let (theirs, _) = resolve(&monitors, &[saved], &[], &[]);
        assert_eq!((theirs[0].scale, theirs[0].rect().w), (1.5, 1200));
    }
}
