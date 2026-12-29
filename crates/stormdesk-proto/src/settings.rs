//! Typed settings schema (SET-002). settingsd stores values; the settings app renders pages from keys.
//!
//! A key is here only while a component applies it (#56): each entry names its consumer. A key for
//! a feature that does not exist yet arrives with that feature.

use serde::{Deserialize, Serialize};

use crate::ipc::Pointing;

/// settingsd's well-known name on the session bus (ADR-0006).
pub const BUS_NAME: &str = "org.stormdesk.Settings1";
/// The object settingsd serves the interface at.
pub const OBJECT_PATH: &str = "/org/stormdesk/Settings1";
/// The interface: `Get(id) -> value`, `Set(id, value)`, and the `Changed(id, value)` signal, all
/// values in their text form (see `Value`'s `Display` and [`Key::parse`]).
pub const INTERFACE: &str = "org.stormdesk.Settings1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Str(String),
}

/// The text form used on D-Bus (`org.stormdesk.Settings1`): `true`/`false`, decimal, or the string.
impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Str(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Bool,
    Int { min: i64, max: i64 },
    Choice(&'static [&'static str]),
    Str,
}

#[derive(Debug, Clone)]
pub struct Key {
    pub id: &'static str,
    pub kind: Kind,
    pub default: fn() -> Value,
    pub description: &'static str,
}

impl Key {
    /// Returns true if `v` is valid for this key.
    pub fn accepts(&self, v: &Value) -> bool {
        match (&self.kind, v) {
            (Kind::Bool, Value::Bool(_)) => true,
            (Kind::Int { min, max }, Value::Int(i)) => (*min..=*max).contains(i),
            (Kind::Choice(opts), Value::Str(s)) => opts.contains(&s.as_str()),
            (Kind::Str, Value::Str(_)) => true,
            _ => false,
        }
    }

    /// Parse the text form of a value for this key; `None` unless the key accepts it.
    pub fn parse(&self, raw: &str) -> Option<Value> {
        let v = match self.kind {
            Kind::Bool => Value::Bool(raw.parse().ok()?),
            Kind::Int { .. } => Value::Int(raw.parse().ok()?),
            Kind::Choice(_) | Kind::Str => Value::Str(raw.into()),
        };
        self.accepts(&v).then_some(v)
    }
}

/// How large text is, everywhere.
pub const TEXT_SIZE: &str = "appearance.text-size";
/// How large the terminal's text is against the other text.
pub const TERMINAL_TEXT_SIZE: &str = "terminal.text-size";

/// Whether colours are in high contrast (THEME-007).
pub const HIGH_CONTRAST: &str = "appearance.high-contrast";

/// The font family of the desktop's text, by its name; empty for the theme's (THEME-013).
pub const FONT: &str = "appearance.font";
/// The font family of the terminal's text; empty for the system's monospace one (TERM-011).
pub const TERMINAL_FONT: &str = "terminal.font";

/// Whether the clock counts 24 hours or twice 12 (PANEL-003).
pub const CLOCK_HOURS: &str = "clock.hours";

/// The values of [`TEXT_SIZE`] and [`TERMINAL_TEXT_SIZE`].
const TEXT_SIZES: &[&str] = &["small", "normal", "large", "larger", "largest"];

/// How large text is for a value of [`TEXT_SIZE`] or [`TERMINAL_TEXT_SIZE`], in hundredths of the
/// usual.
pub fn text_size(value: &str) -> u16 {
    match value {
        "small" => 90,
        "large" => 115,
        "larger" => 130,
        "largest" => 150,
        _ => 100,
    }
}

/// The values of `mouse.speed` and `touchpad.speed`.
const SPEEDS: &[&str] = &["slowest", "slow", "normal", "fast", "fastest"];

/// How far the pointer goes for a value of `mouse.speed` or `touchpad.speed`, in hundredths of the
/// usual.
pub fn speed(value: &str) -> u16 {
    match value {
        "slowest" => 50,
        "slow" => 75,
        "fast" => 150,
        "fastest" => 200,
        _ => 100,
    }
}

impl Pointing {
    /// Take the value of a key, if it is one of COMP-026's or COMP-028's.
    pub fn set(&mut self, id: &str, value: &Value) {
        match (id, value) {
            ("mouse.speed", Value::Str(s)) => self.mouse_speed = speed(s),
            ("mouse.acceleration", Value::Bool(b)) => self.mouse_acceleration = *b,
            ("mouse.left-handed", Value::Bool(b)) => self.left_handed = *b,
            ("mouse.find-with-ctrl", Value::Bool(b)) => self.find_with_ctrl = *b,
            ("touchpad.speed", Value::Str(s)) => self.touchpad_speed = speed(s),
            ("touchpad.tap-to-click", Value::Bool(b)) => self.tap_to_click = *b,
            ("touchpad.natural-scroll", Value::Bool(b)) => self.natural_scroll = *b,
            ("touchpad.ignore-while-typing", Value::Bool(b)) => self.ignore_while_typing = *b,
            _ => {}
        }
    }
}

/// The schema. Add keys here with the spec ID that introduced them and the component that applies
/// them.
pub const KEYS: &[Key] = &[
    // THEME-002; applied by the shell's panel.
    Key {
        id: "appearance.color-scheme",
        kind: Kind::Choice(&["light", "dark"]),
        default: || Value::Str("light".into()),
        description: "Light or dark appearance",
    },
    // COMP-013; applied by the compositor, which hears of it from the shell.
    Key {
        id: "appearance.reduce-motion",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Reduce motion",
    },
    // THEME-012; applied by every stormdesk window, and by the compositor, which hears of it from the
    // shell.
    Key {
        id: TEXT_SIZE,
        kind: Kind::Choice(TEXT_SIZES),
        default: || Value::Str("normal".into()),
        description: "Text size",
    },
    // TERM-012; applied by the terminal.
    Key {
        id: TERMINAL_TEXT_SIZE,
        kind: Kind::Choice(TEXT_SIZES),
        default: || Value::Str("normal".into()),
        description: "Terminal text size",
    },
    // THEME-007; applied by every stormdesk window, and by the compositor, which hears of it from the
    // shell.
    Key {
        id: HIGH_CONTRAST,
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "High contrast",
    },
    // THEME-013; applied by every stormdesk window, and by the compositor, which hears of it from the
    // shell.
    Key {
        id: FONT,
        kind: Kind::Str,
        default: || Value::Str(String::new()),
        description: "Font",
    },
    // TERM-011; applied by the terminal.
    Key {
        id: TERMINAL_FONT,
        kind: Kind::Str,
        default: || Value::Str(String::new()),
        description: "Terminal font",
    },
    // THEME-011; applied by the compositor, which hears of it from the shell.
    Key {
        id: "appearance.pointer-size",
        kind: Kind::Choice(&["small", "medium", "large", "largest", "huge"]),
        default: || Value::Str("medium".into()),
        description: "Pointer size",
    },
    // COMP-026; applied by the compositor, which hears of them from the shell.
    Key {
        id: "mouse.speed",
        kind: Kind::Choice(SPEEDS),
        default: || Value::Str("normal".into()),
        description: "Mouse speed",
    },
    Key {
        id: "mouse.acceleration",
        kind: Kind::Bool,
        default: || Value::Bool(true),
        description: "Mouse acceleration",
    },
    Key {
        id: "mouse.left-handed",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Left-handed mouse",
    },
    // COMP-028; likewise.
    Key {
        id: "mouse.find-with-ctrl",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Ctrl shows the pointer",
    },
    Key {
        id: "touchpad.speed",
        kind: Kind::Choice(SPEEDS),
        default: || Value::Str("normal".into()),
        description: "Touchpad speed",
    },
    Key {
        id: "touchpad.tap-to-click",
        kind: Kind::Bool,
        default: || Value::Bool(true),
        description: "Tap to click",
    },
    Key {
        id: "touchpad.natural-scroll",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Natural scrolling",
    },
    Key {
        id: "touchpad.ignore-while-typing",
        kind: Kind::Bool,
        default: || Value::Bool(true),
        description: "Ignore touchpad while typing",
    },
    // PANEL-006; applied by the shell's panel.
    Key {
        id: "panel.height",
        kind: Kind::Int { min: 24, max: 64 },
        default: || Value::Int(40),
        description: "Panel height in logical pixels",
    },
    Key {
        id: "panel.edge",
        kind: Kind::Choice(&["bottom", "top", "left", "right"]),
        default: || Value::Str("bottom".into()),
        description: "Screen edge the panel is attached to",
    },
    // PANEL-003; applied by the shell's panel. Automatic is as the user's locale has it.
    Key {
        id: CLOCK_HOURS,
        kind: Kind::Choice(&["automatic", "24", "12"]),
        default: || Value::Str("automatic".into()),
        description: "Hours of the clock",
    },
    // WLIST-009; applied by the shell's window list.
    Key {
        id: "window-list.all-workspaces",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Show windows from all workspaces in the window list",
    },
];

/// How large the pointer is for a value of `appearance.pointer-size`, in logical pixels.
pub fn pointer_size(value: &str) -> u16 {
    match value {
        "small" => 24,
        "large" => 48,
        "largest" => 64,
        "huge" => 96,
        _ => 32,
    }
}

pub fn key(id: &str) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_ids_unique() {
        let mut ids = std::collections::HashSet::new();
        for k in KEYS {
            assert!(k.accepts(&(k.default)()), "default invalid for {}", k.id);
            assert!(ids.insert(k.id), "duplicate key {}", k.id);
        }
    }

    /// COMP-026: the schema's defaults are what the compositor does by itself, and every key counts.
    #[test]
    fn pointing_follows_its_keys() {
        let mut p = Pointing {
            mouse_speed: 1,
            mouse_acceleration: false,
            left_handed: true,
            touchpad_speed: 1,
            tap_to_click: false,
            natural_scroll: true,
            ignore_while_typing: false,
            find_with_ctrl: true,
        };
        for k in KEYS {
            p.set(k.id, &(k.default)());
        }
        assert_eq!(p, Pointing::default());
        p.set("touchpad.speed", &Value::Str("fast".into()));
        assert_eq!((p.touchpad_speed, p.mouse_speed), (150, 100));
    }

    #[test]
    fn range_enforced() {
        let k = key("panel.height").unwrap();
        assert!(k.accepts(&Value::Int(40)));
        assert!(!k.accepts(&Value::Int(100)));
        assert!(!k.accepts(&Value::Bool(true)));
    }

    #[test]
    fn text_form_round_trips() {
        for k in KEYS {
            let v = (k.default)();
            assert_eq!(k.parse(&v.to_string()), Some(v), "{}", k.id);
        }
        let edge = key("panel.edge").unwrap();
        assert_eq!(edge.parse("top"), Some(Value::Str("top".into())));
        assert_eq!(edge.parse("left"), Some(Value::Str("left".into())));
        assert_eq!(edge.parse("middle"), None);
        assert_eq!(key("panel.height").unwrap().parse("abc"), None);
    }
}
