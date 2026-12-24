//! The settings the shell applies (SET-003, #56): read from `stormdesk-settingsd` at start and
//! followed through its `Changed` signal, so a change shows without a restart.
//!
//! - `appearance.color-scheme`: the panel's light or dark theme.
//! - `panel.height`: the panel's height and exclusive zone.
//! - `panel.edge`: the screen edge the layer-shell panel is anchored to.
//! - `window-list.all-workspaces`: whether the window list shows every workspace's windows.

use futures_util::{Stream, StreamExt as _};
use stormdesk_proto::settings::{self, Value, key};
use tracing::{debug, warn};

/// Screen edge of the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

impl Edge {
    /// Left and right panels lay out top to bottom (PANEL-006).
    pub fn is_vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

/// What the shell applies, with the schema's defaults until settingsd says otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellSettings {
    pub dark: bool,
    pub panel_height: u32,
    pub edge: Edge,
    pub all_workspaces: bool,
}

/// The keys [`ShellSettings`] follows.
pub const KEYS: &[&str] = &[
    "appearance.color-scheme",
    "panel.height",
    "panel.edge",
    "window-list.all-workspaces",
];

impl Default for ShellSettings {
    fn default() -> Self {
        let mut s = Self {
            dark: false,
            panel_height: stormdesk_theme::PANEL_HEIGHT,
            edge: Edge::Bottom,
            all_workspaces: false,
        };
        for id in KEYS {
            if let Some(k) = key(id) {
                s.set(id, &(k.default)());
            }
        }
        s
    }
}

impl ShellSettings {
    /// Apply `id` = `raw` (the text form settingsd uses). Returns whether anything changed; keys
    /// the shell does not follow and values the schema refuses change nothing.
    pub fn apply(&mut self, id: &str, raw: &str) -> bool {
        let Some(v) = key(id).and_then(|k| k.parse(raw)) else {
            if KEYS.contains(&id) {
                warn!(id, raw, "settingsd sent a value the schema refuses");
            }
            return false;
        };
        let before = *self;
        self.set(id, &v);
        *self != before
    }

    fn set(&mut self, id: &str, v: &Value) {
        match (id, v) {
            ("appearance.color-scheme", Value::Str(s)) => self.dark = s == "dark",
            ("panel.height", Value::Int(h)) => {
                if let Ok(h) = u32::try_from(*h) {
                    self.panel_height = h;
                }
            }
            ("panel.edge", Value::Str(s)) => {
                self.edge = match s.as_str() {
                    "top" => Edge::Top,
                    "left" => Edge::Left,
                    "right" => Edge::Right,
                    _ => Edge::Bottom,
                }
            }
            ("window-list.all-workspaces", Value::Bool(b)) => self.all_workspaces = *b,
            _ => {}
        }
    }
}

/// Read the followed keys from settingsd on `conn` over `initial`, hand the result to
/// `on_change`, then hand it every change settingsd announces. A settingsd that starts later, or
/// again, is read again. Returns when the connection closes or `on_change` returns false (nobody
/// is listening any more).
pub async fn follow(
    conn: &zbus::Connection,
    initial: ShellSettings,
    on_change: impl FnMut(ShellSettings) -> bool,
) -> zbus::Result<()> {
    let proxy = proxy(conn).await?;
    if conn.is_bus() {
        let owners = proxy.receive_owner_changed().await?;
        let starts = owners.map(|owner| owner.is_some());
        follow_starts(conn, initial, starts, on_change).await
    } else {
        follow_starts(conn, initial, futures_util::stream::pending(), on_change).await
    }
}

/// [`follow`], where `starts` says when settingsd has started (true) or ended.
pub async fn follow_starts(
    conn: &zbus::Connection,
    initial: ShellSettings,
    starts: impl Stream<Item = bool>,
    mut on_change: impl FnMut(ShellSettings) -> bool,
) -> zbus::Result<()> {
    let proxy = proxy(conn).await?;
    let mut starts = std::pin::pin!(starts);
    // Subscribe before reading, so a change between the two is not lost.
    let mut changed = proxy.receive_signal("Changed").await?;
    let mut current = initial;
    read(&proxy, &mut current).await;
    if !on_change(current) {
        return Ok(());
    }
    loop {
        let new = tokio::select! {
            msg = changed.next() => {
                let Some(msg) = msg else {
                    return Ok(());
                };
                let (id, raw): (String, String) = msg.body().deserialize()?;
                debug!(%id, %raw, "setting changed");
                current.apply(&id, &raw)
            }
            Some(started) = starts.next() => started && read(&proxy, &mut current).await,
        };
        if new && !on_change(current) {
            return Ok(());
        }
    }
}

async fn proxy(conn: &zbus::Connection) -> zbus::Result<zbus::Proxy<'static>> {
    zbus::Proxy::new(
        conn,
        settings::BUS_NAME,
        settings::OBJECT_PATH,
        settings::INTERFACE,
    )
    .await
}

/// Read every followed key into `current`. Whether anything is new.
async fn read(proxy: &zbus::Proxy<'_>, current: &mut ShellSettings) -> bool {
    let mut new = false;
    for id in KEYS {
        match proxy.call::<_, _, String>("Get", &(*id,)).await {
            Ok(raw) => new |= current.apply(id, &raw),
            Err(e) => {
                warn!(%e, "settingsd did not answer; the shell keeps its settings until it does");
                break;
            }
        }
    }
    new
}

/// Follow settingsd on the session bus from a thread of its own, starting from `initial` and
/// calling `on_change` there until it returns false.
pub fn spawn_follower(
    initial: ShellSettings,
    on_change: impl FnMut(ShellSettings) -> bool + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("settings".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    warn!(%e, "no runtime for following settings");
                    return;
                }
            };
            rt.block_on(async move {
                let result = async {
                    let conn = zbus::Connection::session().await?;
                    follow(&conn, initial, on_change).await
                }
                .await;
                if let Err(e) = result {
                    warn!(%e, "not following settingsd; the shell keeps its current settings");
                }
            });
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_come_from_the_schema() {
        let s = ShellSettings::default();
        assert_eq!(
            s,
            ShellSettings {
                dark: false,
                panel_height: 40,
                edge: Edge::Bottom,
                all_workspaces: false,
            }
        );
    }

    #[test]
    fn apply_follows_the_schema() {
        let mut s = ShellSettings::default();
        assert!(s.apply("panel.edge", "top"));
        assert_eq!(s.edge, Edge::Top);
        assert!(!s.apply("panel.edge", "top"), "no change");
        assert!(!s.apply("panel.edge", "middle"), "refused by the schema");
        assert!(s.apply("panel.edge", "left"));
        assert_eq!(s.edge, Edge::Left);
        assert!(s.apply("panel.edge", "right"));
        assert_eq!(s.edge, Edge::Right);
        assert!(s.edge.is_vertical() && !Edge::Top.is_vertical());
        assert!(s.apply("panel.edge", "top"));
        assert!(s.apply("panel.height", "32"));
        assert_eq!(s.panel_height, 32);
        assert!(!s.apply("panel.height", "200"));
        assert!(s.apply("appearance.color-scheme", "dark"));
        assert!(s.dark);
        assert!(s.apply("window-list.all-workspaces", "true"));
        assert!(s.all_workspaces);
        assert!(!s.apply("no.such-key", "1"));
    }
}
