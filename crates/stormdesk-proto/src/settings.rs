//! Typed settings schema (SET-002). settingsd stores values; the settings app renders pages from keys.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Str(String),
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
}

/// The schema. Add keys here with the spec ID that introduced them.
pub const KEYS: &[Key] = &[
    // THEME-002
    Key {
        id: "appearance.color-scheme",
        kind: Kind::Choice(&["light", "dark"]),
        default: || Value::Str("light".into()),
        description: "Light or dark appearance",
    },
    Key {
        id: "appearance.reduce-motion",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Turn off window and workspace animations",
    },
    // PANEL-006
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
    // WS-001
    Key {
        id: "workspaces.count",
        kind: Kind::Int { min: 1, max: 16 },
        default: || Value::Int(4),
        description: "Number of workspaces",
    },
    // WLIST-009
    Key {
        id: "window-list.all-workspaces",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Show windows from all workspaces in the window list",
    },
    // NOTIF-006
    Key {
        id: "notifications.do-not-disturb",
        kind: Kind::Bool,
        default: || Value::Bool(false),
        description: "Hide notification popups except critical ones",
    },
];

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
}
