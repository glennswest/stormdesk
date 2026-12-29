//! The monitors as a command (SET-014): `monitors` lists those in use, `monitor NAME CHANGE...` changes one,
//! through the compositor and saved in the user's arrangements, as the Displays page does with Keep.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use stormdesk_model::displays::{Display, Layout, SCALES};
use stormdesk_proto::displays::Rotation;
use wayland_client::Connection;

use crate::displays_page::{Files, change_file, read_file};
use crate::outputs::{self, FromLink, Link};

/// How long the compositor has to answer.
const ANSWER: Duration = Duration::from_secs(5);

/// What to change on a monitor.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// As the user wrote it; which one that is depends on the monitor.
    Mode(String),
    Scale(f64),
    Rotation(Rotation),
    Primary,
}

impl Change {
    /// `mode=1920x1080`, `mode=1920x1080@60`, `scale=1.5`, `rotation=left` or `primary`.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(match text.split_once('=') {
            None if text == "primary" => Self::Primary,
            Some(("mode", m)) => Self::Mode(m.into()),
            Some(("scale", s)) => {
                let (least, most) = (SCALES[0], SCALES[SCALES.len() - 1]);
                match s.parse::<f64>() {
                    Ok(n) if (least..=most).contains(&n) => Self::Scale(n),
                    _ => bail!("scale cannot be \"{s}\"; it can be: {least} to {most}"),
                }
            }
            Some(("rotation", r)) => {
                let all = Rotation::ALL.map(Rotation::name);
                match Rotation::ALL.into_iter().find(|x| x.name() == r) {
                    Some(r) => Self::Rotation(r),
                    None => bail!("rotation cannot be \"{r}\"; it can be: {}", all.join(", ")),
                }
            }
            _ => bail!(
                "\"{text}\" is no change to a monitor; there are: mode=WIDTHxHEIGHT[@HZ], scale=NUMBER, \
                 rotation=WAY, primary"
            ),
        })
    }
}

/// Do `changes` to the monitor of `layout` that is called `name`.
fn change(layout: &mut Layout, name: &str, changes: &[Change]) -> anyhow::Result<()> {
    let of = |d: &Display| d.connector.eq_ignore_ascii_case(name);
    let Some(i) = layout.displays.iter().position(of) else {
        let all: Vec<&str> = layout
            .displays
            .iter()
            .map(|d| d.connector.as_str())
            .collect();
        bail!(
            "no monitor in use is called \"{name}\"; there are: {}",
            all.join(", ")
        );
    };
    for c in changes {
        match c {
            Change::Mode(text) => {
                let Some(mode) = layout.displays[i].mode_called(text) else {
                    let all: Vec<String> =
                        layout.displays[i].modes.iter().map(|m| m.name()).collect();
                    bail!("{name} has no mode \"{text}\"; it has: {}", all.join(", "));
                };
                layout.set_mode(i, mode);
            }
            Change::Scale(s) => {
                layout.set_scale(i, *s);
            }
            Change::Rotation(r) => {
                layout.set_rotation(i, *r);
            }
            Change::Primary => {
                layout.set_primary(i);
            }
        }
    }
    Ok(())
}

/// The monitors, a line each and one with the modes.
fn listed(layout: &Layout) -> String {
    let mut out = String::new();
    for d in &layout.displays {
        let modes: Vec<String> = d.modes.iter().map(|m| m.name()).collect();
        out += &format!(
            "{}  {}  mode={} scale={} rotation={}{}  at {},{}\n    modes: {}\n",
            d.connector,
            d.identity,
            d.mode.name(),
            d.scale,
            d.rotation.name(),
            if d.primary { " primary" } else { "" },
            d.position.0,
            d.position.1,
            modes.join(", "),
        );
    }
    out
}

/// The compositor of the session this runs in or, as from afar, of the user's session on this machine.
pub fn connect() -> anyhow::Result<Connection> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Ok(Connection::connect_to_env()?);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .context("there is no XDG_RUNTIME_DIR to look for the session in")?;
    let mut sockets: Vec<PathBuf> = std::fs::read_dir(&dir)
        .with_context(|| format!("looking for the session in {}", dir.display()))?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            name.strip_prefix("wayland-")
                .is_some_and(|n| n.parse::<u32>().is_ok())
        })
        .collect();
    sockets.sort();
    let stream = sockets
        .iter()
        .find_map(|p| UnixStream::connect(p).ok())
        .context("the user has no desktop session on this machine")?;
    Ok(Connection::from_socket(stream)?)
}

/// The monitors as they are now.
fn now(link: &Link, files: &Files) -> anyhow::Result<Layout> {
    let end = Instant::now() + ANSWER;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let event = link.events.recv_timeout(left);
        if let FromLink::Monitors { used, .. } =
            event.context("the compositor did not say which monitors there are")?
        {
            let user = files.user.as_deref().map(read_file).unwrap_or_default();
            let admin = read_file(&files.admin);
            return Ok(Layout::new(used, &[&user.arrangement, &admin.arrangement]));
        }
    }
}

/// `monitors`: what there is to print.
pub fn list(conn: Connection, files: &Files) -> anyhow::Result<String> {
    Ok(listed(&now(&outputs::spawn(conn)?, files)?))
}

/// `monitor NAME CHANGE...`: in use at once, and saved if the compositor took it.
pub fn set(conn: Connection, files: &Files, name: &str, changes: &[Change]) -> anyhow::Result<()> {
    let link = outputs::spawn(conn)?;
    let mut layout = now(&link, files)?;
    change(&mut layout, name, changes)?;
    link.apply(layout.clone());
    let end = Instant::now() + ANSWER;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match link
            .events
            .recv_timeout(left)
            .context("the compositor did not answer")?
        {
            FromLink::Applied(true) => break,
            FromLink::Applied(false) => bail!("the compositor did not take it; nothing is changed"),
            FromLink::Monitors { .. } => {}
        }
    }
    let path = files
        .user
        .as_deref()
        .context("there is no configuration directory to save it in")?;
    change_file(path, |f| f.save(layout.arrangement()))
        .map_err(anyhow::Error::msg)
        .context("in use, but not saved")
}

#[cfg(test)]
mod tests {
    use super::*;
    use stormdesk_model::displays::Mode;

    fn layout() -> Layout {
        let mode = |width, height, refresh| Mode {
            width,
            height,
            refresh,
        };
        let one = |connector: &str, x| Display {
            connector: connector.into(),
            identity: format!("Maker {connector}"),
            modes: vec![mode(1920, 1080, 60_000), mode(1280, 720, 59_940)],
            mode: mode(1920, 1080, 60_000),
            position: (x, 0),
            scale: 1.0,
            rotation: Rotation::Normal,
            primary: false,
        };
        Layout::new(vec![one("DP-1", 0), one("DP-2", 1920)], &[])
    }

    fn changed(name: &str, changes: &[&str]) -> anyhow::Result<Layout> {
        let changes: Vec<Change> = changes
            .iter()
            .map(|c| Change::parse(c))
            .collect::<anyhow::Result<_>>()?;
        let mut l = layout();
        change(&mut l, name, &changes)?;
        Ok(l)
    }

    /// SET-014-a.
    #[test]
    fn set_014_a_a_monitor_is_changed_by_name() {
        let l = changed("dp-1", &["mode=1280x720@60", "rotation=left", "scale=2"]).unwrap();
        assert_eq!(l.displays[0].size(), (360, 640));
        assert!(l.connected() && l.displays[0].primary);
        let l = changed("DP-2", &["primary"]).unwrap();
        assert!(l.displays[1].primary && !l.displays[0].primary);
        let text = listed(&l);
        assert!(
            text.contains("DP-2  Maker DP-2  mode=1920x1080@60 scale=1 rotation=normal primary"),
            "{text}"
        );
        assert!(
            text.contains("modes: 1920x1080@60, 1280x720@59.94"),
            "{text}"
        );
    }

    #[test]
    fn what_a_monitor_cannot_be_is_said() {
        let why = |name: &str, c: &str| changed(name, &[c]).unwrap_err().to_string();
        assert!(why("DP-3", "primary").contains("DP-1, DP-2"));
        assert!(why("DP-1", "mode=800x600").contains("1280x720@59.94"));
        assert!(why("DP-1", "scale=9").contains("1 to 3"));
        assert!(why("DP-1", "rotation=up").contains("upside-down"));
        assert!(why("DP-1", "bright").contains("rotation=WAY"));
    }
}
