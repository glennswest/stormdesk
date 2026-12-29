//! The settings the shell applies (SET-003, #56): read from `stormdesk-settingsd` at start and
//! followed through its `Changed` signal, so a change shows without a restart.
//!
//! - `appearance.color-scheme`: the panel's light or dark theme.
//! - `appearance.reduce-motion`: passed on to the compositor, which animates (COMP-013).
//! - `appearance.text-size`: how large text is, also passed on to the compositor (THEME-012).
//! - `appearance.font`: the family of its text, likewise (THEME-013).
//! - `appearance.pointer-size`: passed on to the compositor, which draws the pointer (THEME-011).
//! - `mouse.*` and `touchpad.*`: passed on to the compositor, which reads the devices (COMP-026).
//! - `panel.height`: the panel's height and exclusive zone.
//! - `panel.edge`: the screen edge the layer-shell panel is anchored to.
//! - `clock.hours`: whether the clock counts 24 hours (PANEL-003).
//! - `window-list.all-workspaces`: whether the window list shows every workspace's windows.

use futures_util::Stream;
use stormdesk_platform::settings::{self as shared, Values};
use stormdesk_proto::ipc::Pointing;
use stormdesk_proto::settings::{
    CLOCK_HOURS, FONT, HIGH_CONTRAST, TEXT_SIZE, Value, key, pointer_size, text_size,
};
use tracing::warn;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSettings {
    pub dark: bool,
    pub high_contrast: bool,
    pub reduce_motion: bool,
    /// In hundredths of the usual.
    pub text_size: u16,
    /// The family of its text; empty for the theme's.
    pub font: String,
    /// In logical pixels.
    pub pointer_size: u16,
    pub pointing: Pointing,
    pub panel_height: u32,
    pub edge: Edge,
    /// Whether the clock counts twice 12 hours; as the locale has it where the user did not say.
    pub twelve_hours: Option<bool>,
    pub all_workspaces: bool,
}

/// The keys [`ShellSettings`] follows.
pub const KEYS: &[&str] = &[
    "appearance.color-scheme",
    HIGH_CONTRAST,
    "appearance.reduce-motion",
    TEXT_SIZE,
    FONT,
    "appearance.pointer-size",
    "mouse.speed",
    "mouse.acceleration",
    "mouse.left-handed",
    "mouse.find-with-ctrl",
    "touchpad.speed",
    "touchpad.tap-to-click",
    "touchpad.natural-scroll",
    "touchpad.ignore-while-typing",
    "panel.height",
    "panel.edge",
    CLOCK_HOURS,
    "window-list.all-workspaces",
];

impl Default for ShellSettings {
    fn default() -> Self {
        let mut s = Self {
            dark: false,
            high_contrast: false,
            reduce_motion: false,
            text_size: 100,
            font: String::new(),
            pointer_size: 32,
            pointing: Pointing::default(),
            panel_height: stormdesk_theme::PANEL_HEIGHT,
            edge: Edge::Bottom,
            twelve_hours: None,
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
        let before = self.clone();
        self.set(id, &v);
        *self != before
    }

    fn set(&mut self, id: &str, v: &Value) {
        match (id, v) {
            ("appearance.color-scheme", Value::Str(s)) => self.dark = s == "dark",
            (HIGH_CONTRAST, Value::Bool(b)) => self.high_contrast = *b,
            ("appearance.reduce-motion", Value::Bool(b)) => self.reduce_motion = *b,
            (TEXT_SIZE, Value::Str(s)) => self.text_size = text_size(s),
            (FONT, Value::Str(s)) => self.font.clone_from(s),
            ("appearance.pointer-size", Value::Str(s)) => self.pointer_size = pointer_size(s),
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
            (CLOCK_HOURS, Value::Str(s)) => {
                self.twelve_hours = match s.as_str() {
                    "12" => Some(true),
                    "24" => Some(false),
                    _ => None,
                }
            }
            ("window-list.all-workspaces", Value::Bool(b)) => self.all_workspaces = *b,
            _ => self.pointing.set(id, v),
        }
    }
}

/// `on_change` for the settings, from the values of single keys: called with the first, and with each
/// that changes something.
fn applied(
    initial: ShellSettings,
    mut on_change: impl FnMut(ShellSettings) -> bool,
) -> impl FnMut(Values) -> bool {
    let mut current = initial;
    let mut first = true;
    move |values| {
        let mut new = std::mem::take(&mut first);
        for (id, raw) in values {
            new |= current.apply(&id, &raw);
        }
        !new || on_change(current.clone())
    }
}

/// Read the followed keys from settingsd on `conn` over `initial`, hand the result to
/// `on_change`, then hand it every change. Returns when the connection closes or `on_change`
/// returns false ([`shared::follow`]).
pub async fn follow(
    conn: &zbus::Connection,
    initial: ShellSettings,
    on_change: impl FnMut(ShellSettings) -> bool,
) -> zbus::Result<()> {
    shared::follow(conn, KEYS, applied(initial, on_change)).await
}

/// [`follow`], where `starts` says when settingsd has started (true) or ended.
pub async fn follow_starts(
    conn: &zbus::Connection,
    initial: ShellSettings,
    starts: impl Stream<Item = bool>,
    on_change: impl FnMut(ShellSettings) -> bool,
) -> zbus::Result<()> {
    shared::follow_starts(conn, KEYS, starts, applied(initial, on_change)).await
}

/// Follow settingsd on the session bus from a thread of its own, starting from `initial` and
/// calling `on_change` there until it returns false.
pub fn spawn_follower(
    initial: ShellSettings,
    on_change: impl FnMut(ShellSettings) -> bool + Send + 'static,
) -> std::io::Result<()> {
    shared::spawn_follower(KEYS, applied(initial, on_change))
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
                high_contrast: false,
                reduce_motion: false,
                text_size: 100,
                font: String::new(),
                pointer_size: 32,
                pointing: Pointing::default(),
                panel_height: 40,
                edge: Edge::Bottom,
                twelve_hours: None,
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
        assert!(s.apply(TEXT_SIZE, "largest"));
        assert_eq!(s.text_size, 150);
        assert!(s.apply(CLOCK_HOURS, "12"));
        assert_eq!(s.twelve_hours, Some(true));
        assert!(s.apply(FONT, "Some Sans"));
        assert_eq!(s.font, "Some Sans");
        assert!(s.apply("appearance.pointer-size", "large"));
        assert_eq!(s.pointer_size, 48);
        assert!(s.apply("touchpad.natural-scroll", "true"));
        assert!(s.pointing.natural_scroll);
        assert!(s.apply("window-list.all-workspaces", "true"));
        assert!(s.all_workspaces);
        assert!(!s.apply("no.such-key", "1"));
    }
}
