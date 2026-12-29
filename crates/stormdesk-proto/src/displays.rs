//! The display arrangements file (SET-006, COMP-015): where each monitor of a set of connected
//! monitors sits in the one desktop, at which mode, refresh and scale, and which is primary.
//!
//! The user's file is `$XDG_CONFIG_HOME/stormdesk/displays.toml` (the settings app's Displays
//! page writes it); the administrator's default for all users is `/etc/stormdesk/displays.toml`.
//! Both have the same form: a list of arrangements, one per set of monitors.
//!
//! ```toml
//! [[arrangement]]
//! [[arrangement.monitor]]
//! identity = "Maker Model 1234"
//! x = 0
//! y = 0
//! scale = 1.5
//! primary = true
//! [[arrangement.monitor]]
//! connector = "DP-2"
//! x = 2560
//! y = 0
//! width = 3840
//! height = 2160
//! refresh = 60000
//! rotation = "left"
//! ```
//!
//! A monitor is named by its identity ([`identity`]) or, where that is not known in advance (an
//! administrator's default for a fleet), by its connector. Positions are logical pixels, modes
//! physical pixels, refresh rates millihertz.
//!
//! How a set of monitors is used (COMP-027), where not each has a part of the desktop:
//!
//! ```toml
//! [[screens]]
//! monitors = ["Maker Model 1234", "DP-2"]
//! show = "mirror"
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The administrator's default arrangements, for all users.
pub const ADMIN_FILE: &str = "/etc/stormdesk/displays.toml";

/// The user's arrangements file under a configuration directory (`$XDG_CONFIG_HOME`).
pub fn user_file(config_home: &Path) -> PathBuf {
    config_home.join("stormdesk").join("displays.toml")
}

/// A monitor's identity: make, model and serial, the empty ones left out. The same monitor has
/// it on any connector.
pub fn identity(make: &str, model: &str, serial: &str) -> String {
    [make, model, serial]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

/// An arrangements file: `[[arrangement]]` tables, each with `[[arrangement.monitor]]` entries.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArrangementFile {
    #[serde(default)]
    pub arrangement: Vec<Arrangement>,
    /// How sets of monitors are used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screens: Vec<ScreensFor>,
}

/// Which of the connected monitors are used, and for what (COMP-027).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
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
    /// The choices there are for monitors on these connectors, in the order Super+P takes them.
    pub fn choices(connectors: &[String]) -> Vec<Self> {
        let own = connectors.iter().filter(|c| is_built_in(c)).count();
        let mut all = vec![Self::Extend];
        if connectors.len() > 1 {
            all.push(Self::Mirror);
            if (1..connectors.len()).contains(&own) {
                all.extend([Self::External, Self::BuiltIn]);
            }
        }
        all
    }

    /// The next choice there is for monitors on these connectors.
    pub fn next(self, connectors: &[String]) -> Self {
        let mut rest = Self::choices(connectors)
            .into_iter()
            .skip_while(|s| *s != self);
        rest.next();
        rest.next().unwrap_or_default()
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

/// How the picture is turned on a monitor that does not stand upright (COMP-029).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rotation {
    #[default]
    Normal,
    /// A quarter against the clock: its top is at the monitor's left edge.
    Left,
    UpsideDown,
    /// A quarter with the clock: its top is at the monitor's right edge.
    Right,
}

impl Rotation {
    pub const ALL: [Self; 4] = [Self::Normal, Self::Left, Self::UpsideDown, Self::Right];

    /// As the arrangements file has it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Left => "left",
            Self::UpsideDown => "upside-down",
            Self::Right => "right",
        }
    }

    pub fn is_normal(&self) -> bool {
        *self == Self::Normal
    }

    /// The size of the picture on a monitor of `size`, and the other way round.
    pub fn turned<T>(self, size: (T, T)) -> (T, T) {
        match self {
            Self::Normal | Self::UpsideDown => size,
            Self::Left | Self::Right => (size.1, size.0),
        }
    }

    /// The place in the picture, from 0 to 1 to the right and down, that is `at` on the monitor.
    pub fn upright(self, (x, y): (f64, f64)) -> (f64, f64) {
        match self {
            Self::Normal => (x, y),
            Self::Left => (1.0 - y, x),
            Self::UpsideDown => (1.0 - x, 1.0 - y),
            Self::Right => (y, 1.0 - x),
        }
    }
}

/// How one set of monitors is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreensFor {
    /// The monitors' identities, or the connectors of those that have none, sorted.
    pub monitors: Vec<String>,
    pub show: Screens,
}

impl ScreensFor {
    pub fn new(monitors: &[MonitorName<'_>], show: Screens) -> Self {
        let mut monitors: Vec<String> = monitors
            .iter()
            .map(|m| {
                if m.identity.is_empty() {
                    m.connector
                } else {
                    m.identity
                }
                .to_owned()
            })
            .collect();
        monitors.sort();
        Self { monitors, show }
    }

    /// Put this into `all` in place of what is there for the same monitors.
    pub fn save(self, all: &mut Vec<Self>) {
        all.retain(|s| s.monitors != self.monitors);
        all.insert(0, self);
    }
}

/// How exactly `monitors` are used, as `saved` has it: extended where it does not say, or says what
/// these monitors cannot do.
pub fn screens_for<'a>(
    saved: impl IntoIterator<Item = &'a ScreensFor>,
    monitors: &[MonitorName<'_>],
) -> Screens {
    let these = ScreensFor::new(monitors, Screens::Extend).monitors;
    let connectors: Vec<String> = monitors.iter().map(|m| m.connector.to_owned()).collect();
    saved
        .into_iter()
        .find(|s| s.monitors == these)
        .map(|s| s.show)
        .filter(|s| Screens::choices(&connectors).contains(s))
        .unwrap_or_default()
}

impl ArrangementFile {
    /// Read a file's text, checking what TOML alone does not.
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
                if p.refresh.is_some() && p.width.is_none() {
                    return Err(ArrangementError("a refresh rate needs a mode".into()));
                }
            }
        }
        Ok(file)
    }

    /// The file's text.
    pub fn to_toml(&self) -> Result<String, ArrangementError> {
        toml::to_string(self).map_err(|e| ArrangementError(e.to_string()))
    }

    /// Save `arrangement` (SET-006: per set of connected monitors): it replaces the one for the
    /// same monitors, if there is one, and goes first.
    pub fn save(&mut self, arrangement: Arrangement) {
        let key = arrangement.key();
        self.arrangement.retain(|a| a.key() != key);
        self.arrangement.insert(0, arrangement);
    }
}

/// An arrangements file that could not be read or written.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("display arrangement: {0}")]
pub struct ArrangementError(pub String);

/// One arrangement: where each of a set of monitors goes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arrangement {
    #[serde(default)]
    pub monitor: Vec<Placement>,
}

/// A connected monitor, as an arrangement names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorName<'a> {
    pub identity: &'a str,
    pub connector: &'a str,
}

/// The first of `arrangements` that places exactly `monitors`, as each monitor's placement in
/// the order given (COMP-015: an arrangement applies only to exactly its monitors).
pub fn find<'a>(
    arrangements: &'a [Arrangement],
    monitors: &[MonitorName<'_>],
) -> Option<Vec<&'a Placement>> {
    arrangements.iter().find_map(|a| a.placements_for(monitors))
}

impl Arrangement {
    /// Each monitor's placement, in the order given, if this places exactly `monitors`.
    pub fn placements_for(&self, monitors: &[MonitorName<'_>]) -> Option<Vec<&Placement>> {
        if self.monitor.len() != monitors.len() {
            return None;
        }
        let mut used = vec![false; self.monitor.len()];
        let mut out = Vec::with_capacity(monitors.len());
        for m in monitors {
            let i = (0..self.monitor.len()).find(|&i| !used[i] && self.monitor[i].names(m))?;
            used[i] = true;
            out.push(&self.monitor[i]);
        }
        Some(out)
    }

    /// The set of monitors it places, as their names, sorted.
    fn key(&self) -> Vec<String> {
        let mut k: Vec<String> = self
            .monitor
            .iter()
            .map(|p| match (&p.identity, &p.connector) {
                (Some(i), _) => format!("identity:{i}"),
                (None, Some(c)) => format!("connector:{c}"),
                (None, None) => String::new(),
            })
            .collect();
        k.sort();
        k
    }
}

/// One monitor's place in an arrangement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector: Option<String>,
    /// The top left, in logical pixels.
    pub x: i32,
    pub y: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// The mode, in physical pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
    /// The mode's refresh rate, in millihertz.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh: Option<i32>,
    #[serde(default, skip_serializing_if = "Rotation::is_normal")]
    pub rotation: Rotation,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

impl Placement {
    /// Whether this places monitor `m`: by identity where it has one, else by connector.
    pub fn names(&self, m: &MonitorName<'_>) -> bool {
        match (&self.identity, &self.connector) {
            (Some(id), _) => id == m.identity,
            (None, Some(c)) => c == m.connector,
            (None, None) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// COMP-029: the picture's top left is where the rotation says, and its corners are the monitor's.
    #[test]
    fn a_rotation_turns_the_picture() {
        assert_eq!(Rotation::Left.upright((0.0, 1.0)), (0.0, 0.0));
        assert_eq!(Rotation::Right.upright((1.0, 0.0)), (0.0, 0.0));
        assert_eq!(Rotation::UpsideDown.upright((1.0, 1.0)), (0.0, 0.0));
        assert_eq!(Rotation::Left.turned((3, 2)), (2, 3));
        for r in Rotation::ALL {
            let text = format!(
                "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\nrotation = \"{}\"\n",
                r.name()
            );
            let file = ArrangementFile::parse(&text).unwrap();
            assert_eq!(file.arrangement[0].monitor[0].rotation, r);
            assert_eq!(ArrangementFile::parse(&file.to_toml().unwrap()), Ok(file));
        }
    }

    fn placement(identity: &str, x: i32, primary: bool) -> Placement {
        Placement {
            identity: Some(identity.into()),
            x,
            scale: Some(1.5),
            width: Some(2560),
            height: Some(1440),
            refresh: Some(144_000),
            primary,
            ..Placement::default()
        }
    }

    #[test]
    fn identity_leaves_out_what_is_missing() {
        assert_eq!(identity("Maker", "Model", "1234"), "Maker Model 1234");
        assert_eq!(identity("Maker", "", "1234"), "Maker 1234");
        assert_eq!(identity("", "", ""), "");
    }

    #[test]
    fn a_file_reads_back_what_was_written() {
        let mut f = ArrangementFile::default();
        f.save(Arrangement {
            monitor: vec![placement("A 1", 0, true), placement("B 2", 1707, false)],
        });
        let text = f.to_toml().unwrap();
        assert!(text.contains("[[arrangement.monitor]]"), "{text}");
        assert!(!text.contains("connector"), "{text}");
        assert_eq!(ArrangementFile::parse(&text).unwrap(), f);
    }

    /// SET-006: saving replaces the arrangement for the same monitors, whatever their order,
    /// and keeps the others.
    #[test]
    fn saving_is_per_set_of_monitors() {
        let mut f = ArrangementFile::default();
        f.save(Arrangement {
            monitor: vec![placement("A 1", 0, true), placement("B 2", 1707, false)],
        });
        f.save(Arrangement {
            monitor: vec![placement("A 1", 0, true)],
        });
        f.save(Arrangement {
            monitor: vec![placement("B 2", 0, true), placement("A 1", 1707, false)],
        });
        assert_eq!(f.arrangement.len(), 2);
        assert_eq!(f.arrangement[0].monitor[0].identity.as_deref(), Some("B 2"));
        assert_eq!(f.arrangement[1].monitor.len(), 1);
    }

    #[test]
    fn an_arrangement_places_exactly_its_monitors() {
        let a = Arrangement {
            monitor: vec![
                placement("A 1", 0, true),
                Placement {
                    connector: Some("DP-2".into()),
                    x: 1707,
                    ..Placement::default()
                },
            ],
        };
        let name = |identity, connector| MonitorName {
            identity,
            connector,
        };
        let both = [name("C 3", "DP-2"), name("A 1", "DP-1")];
        let p = find(std::slice::from_ref(&a), &both).unwrap();
        assert_eq!((p[0].x, p[1].x), (1707, 0));
        assert!(find(std::slice::from_ref(&a), &both[..1]).is_none());
        assert!(
            find(
                std::slice::from_ref(&a),
                &[name("A 1", "DP-1"), name("B", "DP-3")]
            )
            .is_none()
        );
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
        assert_eq!(Screens::External.next(&names(&["eDP-1"])), Screens::Extend);
        assert_eq!(Screens::Extend.used(&laptop), laptop);
        assert_eq!(Screens::Mirror.used(&laptop), ["eDP-1"]);
        assert_eq!(Screens::External.used(&laptop), ["DP-1"]);
        assert_eq!(Screens::BuiltIn.used(&laptop), ["eDP-1"]);
        assert_eq!(Screens::Mirror.used(&names(&["DP-1", "DP-2"])), ["DP-1"]);
    }

    /// COMP-027: what is saved is for exactly those monitors, in any order.
    #[test]
    fn screens_are_saved_per_set_of_monitors() {
        let own = MonitorName {
            identity: "",
            connector: "eDP-1",
        };
        let beamer = MonitorName {
            identity: "B 2",
            connector: "DP-1",
        };
        let mut f = ArrangementFile::default();
        ScreensFor::new(&[own, beamer], Screens::Mirror).save(&mut f.screens);
        ScreensFor::new(&[beamer, own], Screens::External).save(&mut f.screens);
        assert_eq!(f.screens.len(), 1);
        let text = f.to_toml().unwrap();
        assert!(text.contains("show = \"external\""), "{text}");
        let read = ArrangementFile::parse(&text).unwrap();
        assert_eq!(read, f);
        assert_eq!(
            screens_for(&read.screens, &[own, beamer]),
            Screens::External
        );
        assert_eq!(screens_for(&read.screens, &[own]), Screens::Extend);
        // On another connector it is the same monitor, but not every choice may be there.
        let two = MonitorName {
            identity: "",
            connector: "DP-3",
        };
        ScreensFor::new(&[two, beamer], Screens::BuiltIn).save(&mut f.screens);
        assert_eq!(screens_for(&f.screens, &[two, beamer]), Screens::Extend);
    }

    #[test]
    fn bad_files_are_refused() {
        for text in [
            "nonsense",
            "[[arrangement]]\n[[arrangement.monitor]]\nx = 0\ny = 0\n",
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\nscale = 0.0\n",
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\nwidth = 10\n",
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\nrefresh = 60000\n",
            "[[arrangement]]\n[[arrangement.monitor]]\nconnector = \"A\"\nx = 0\ny = 0\nextra = 1\n",
        ] {
            assert!(ArrangementFile::parse(text).is_err(), "{text}");
        }
    }
}
