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
//! ```
//!
//! A monitor is named by its identity ([`identity`]) or, where that is not known in advance (an
//! administrator's default for a fleet), by its connector. Positions are logical pixels, modes
//! physical pixels, refresh rates millihertz.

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
