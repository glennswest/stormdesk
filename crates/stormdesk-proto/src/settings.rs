//! Typed settings schema (SET-002). settingsd stores values; the settings app renders pages from keys.
//!
//! A key is here only while a component applies it (#56): each entry names its consumer. A key for
//! a feature that does not exist yet arrives with that feature.

use serde::{Deserialize, Serialize};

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
        description: "Reduce motion: windows and menus come and go at once",
    },
    // THEME-011; applied by the compositor, which hears of it from the shell.
    Key {
        id: "appearance.pointer-size",
        kind: Kind::Choice(&["small", "medium", "large", "largest"]),
        default: || Value::Str("medium".into()),
        description: "Pointer size",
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
