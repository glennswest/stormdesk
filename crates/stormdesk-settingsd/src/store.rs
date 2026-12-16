//! Settings store: schema validation (SET-002), user file (SET-003), admin defaults and locks (SET-005).
//!
//! Layering, lowest to highest: schema default → admin defaults → user value. Keys listed in an
//! admin file's top-level `locked` array ignore user values.

use std::collections::{BTreeMap, BTreeSet};
use stormdesk_proto::settings::{Value, key};

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum StoreError {
    #[error("unknown key {0}")]
    UnknownKey(String),
    #[error("invalid value for {0}")]
    Invalid(String),
    #[error("{0} is locked by the administrator")]
    Locked(String),
    #[error("parse error: {0}")]
    Parse(String),
}

fn from_toml(v: &toml::Value) -> Option<Value> {
    match v {
        toml::Value::Boolean(b) => Some(Value::Bool(*b)),
        toml::Value::Integer(i) => Some(Value::Int(*i)),
        toml::Value::String(s) => Some(Value::Str(s.clone())),
        _ => None,
    }
}

fn to_toml(v: &Value) -> toml::Value {
    match v {
        Value::Bool(b) => toml::Value::Boolean(*b),
        Value::Int(i) => toml::Value::Integer(*i),
        Value::Str(s) => toml::Value::String(s.clone()),
    }
}

#[derive(Debug, Default)]
pub struct Store {
    admin: BTreeMap<String, Value>,
    locked: BTreeSet<String>,
    user: BTreeMap<String, Value>,
}

/// Flatten `[panel] height = 40` into `panel.height`.
fn flatten(prefix: &str, t: &toml::Table, out: &mut Vec<(String, toml::Value)>) {
    for (k, v) in t {
        let full = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            toml::Value::Table(inner) => flatten(&full, inner, out),
            other => out.push((full, other.clone())),
        }
    }
}

type Layer = (Vec<(String, Value)>, Vec<String>);

fn parse_layer(text: &str) -> Result<Layer, StoreError> {
    let mut table: toml::Table = text
        .parse()
        .map_err(|e| StoreError::Parse(format!("{e}")))?;
    let locked = match table.remove("locked") {
        Some(toml::Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        _ => vec![],
    };
    let mut flat = vec![];
    flatten("", &table, &mut flat);
    let mut out = vec![];
    for (id, tv) in flat {
        let k = key(&id).ok_or_else(|| StoreError::UnknownKey(id.clone()))?;
        let v = from_toml(&tv)
            .filter(|v| k.accepts(v))
            .ok_or(StoreError::Invalid(id.clone()))?;
        out.push((id, v));
    }
    Ok((out, locked))
}

impl Store {
    /// Load an admin file (`/etc/stormdesk/settings.d/*.toml`). Top-level `locked = [...]` lists keys.
    pub fn load_admin(&mut self, text: &str) -> Result<(), StoreError> {
        let (values, locked) = parse_layer(text)?;
        self.admin.extend(values);
        self.locked.extend(locked);
        Ok(())
    }

    /// Load the user file. Invalid entries reject the whole file so a typo never half-applies.
    pub fn load_user(&mut self, text: &str) -> Result<(), StoreError> {
        let (values, _) = parse_layer(text)?;
        self.user = values.into_iter().collect();
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Value, StoreError> {
        let k = key(id).ok_or_else(|| StoreError::UnknownKey(id.into()))?;
        if !self.locked.contains(id)
            && let Some(v) = self.user.get(id)
        {
            return Ok(v.clone());
        }
        Ok(self.admin.get(id).cloned().unwrap_or_else(k.default))
    }

    pub fn set(&mut self, id: &str, v: Value) -> Result<(), StoreError> {
        let k = key(id).ok_or_else(|| StoreError::UnknownKey(id.into()))?;
        if self.locked.contains(id) {
            return Err(StoreError::Locked(id.into()));
        }
        if !k.accepts(&v) {
            return Err(StoreError::Invalid(id.into()));
        }
        self.user.insert(id.into(), v);
        Ok(())
    }

    /// Serialize user values as TOML dotted keys (re-loadable with `load_user`).
    pub fn user_toml(&self) -> String {
        let mut s = String::new();
        for (k, v) in &self.user {
            s.push_str(&format!("{k} = {}\n", to_toml(v)));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_then_user() {
        let mut s = Store::default();
        assert_eq!(s.get("panel.height").unwrap(), Value::Int(40));
        s.load_user("[panel]\nheight = 48\n").unwrap();
        assert_eq!(s.get("panel.height").unwrap(), Value::Int(48));
    }

    #[test]
    fn set_005_admin_lock_wins() {
        let mut s = Store::default();
        s.load_admin(
            "locked = [\"appearance.color-scheme\"]\n[appearance]\ncolor-scheme = \"dark\"\n",
        )
        .unwrap();
        s.load_user("[appearance]\ncolor-scheme = \"light\"\n")
            .unwrap();
        assert_eq!(
            s.get("appearance.color-scheme").unwrap(),
            Value::Str("dark".into())
        );
        assert_eq!(
            s.set("appearance.color-scheme", Value::Str("light".into())),
            Err(StoreError::Locked("appearance.color-scheme".into()))
        );
    }

    #[test]
    fn invalid_user_file_rejected() {
        let mut s = Store::default();
        assert!(s.load_user("[panel]\nheight = 999\n").is_err());
        assert!(s.load_user("nonsense.key = 1\n").is_err());
    }

    #[test]
    fn round_trip() {
        let mut s = Store::default();
        s.set("workspaces.count", Value::Int(6)).unwrap();
        let text = s.user_toml();
        let mut t = Store::default();
        t.load_user(&text).unwrap();
        assert_eq!(t.get("workspaces.count").unwrap(), Value::Int(6));
    }
}
