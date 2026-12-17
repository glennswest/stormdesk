//! THEME-004: the desktop's appearance for the settings portal. settingsd is the backend of
//! `org.freedesktop.impl.portal.Settings`, on its own bus name at [`PATH`]: the
//! `org.freedesktop.appearance` namespace's `color-scheme` (1 dark, 2 light) and `accent-color`
//! (red, green and blue, 0 to 1), read from the store, and `SettingChanged` when the colour
//! scheme changes.

use std::collections::HashMap;
use std::sync::Arc;

use stormdesk_proto::settings::Value;
use stormdesk_theme::{Accent, palette};
use tokio::sync::Mutex;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{self, OwnedValue};

use crate::store::Store;

/// Where the portal finds its backend's interface.
pub const PATH: &str = "/org/freedesktop/portal/desktop";
/// The namespace of the settings served.
pub const APPEARANCE: &str = "org.freedesktop.appearance";
/// The store key the portal's colour scheme follows.
pub const SCHEME_KEY: &str = "appearance.color-scheme";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.portal.Error")]
pub enum PortalError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The setting asked for does not exist.
    NotFound(String),
}

#[derive(Debug)]
pub struct Portal {
    pub store: Arc<Mutex<Store>>,
}

/// The portal's `color-scheme` for a store value: 1 prefers dark, 2 prefers light.
pub fn color_scheme(scheme: &str) -> u32 {
    if scheme == "dark" { 1 } else { 2 }
}

/// The accent for a store value, as red, green and blue from 0 to 1.
pub fn accent_color(scheme: &str) -> (f64, f64, f64) {
    let a = palette(crate::exports::variant(scheme), Accent::default()).accent;
    let f = |c: u8| f64::from(c) / 255.0;
    (f(a.0), f(a.1), f(a.2))
}

/// Whether `namespace` is asked for by `patterns`: none asks for all; a pattern ending in `*`
/// matches what starts with the rest.
fn wanted(patterns: &[String], namespace: &str) -> bool {
    patterns.is_empty()
        || patterns.iter().any(|p| match p.strip_suffix('*') {
            Some(prefix) => namespace.starts_with(prefix),
            None => p == namespace || p.is_empty(),
        })
}

impl Portal {
    async fn appearance(&self) -> zbus::Result<HashMap<String, OwnedValue>> {
        let scheme = match self.store.lock().await.get(SCHEME_KEY) {
            Ok(Value::Str(s)) => s,
            _ => String::new(),
        };
        let accent = OwnedValue::try_from(zvariant::Value::from(accent_color(&scheme)))
            .map_err(zbus::Error::Variant)?;
        Ok(HashMap::from([
            (
                "color-scheme".to_owned(),
                OwnedValue::from(color_scheme(&scheme)),
            ),
            ("accent-color".to_owned(), accent),
        ]))
    }

    /// Announce the colour scheme `scheme` (a store value) to the portal.
    pub async fn scheme_changed(emitter: &SignalEmitter<'_>, scheme: &str) -> zbus::Result<()> {
        Self::setting_changed(
            emitter,
            APPEARANCE,
            "color-scheme",
            zvariant::Value::from(color_scheme(scheme)),
        )
        .await?;
        Self::setting_changed(
            emitter,
            APPEARANCE,
            "accent-color",
            zvariant::Value::from(accent_color(scheme)),
        )
        .await
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Settings")]
impl Portal {
    async fn read_all(
        &self,
        namespaces: Vec<String>,
    ) -> Result<HashMap<String, HashMap<String, OwnedValue>>, PortalError> {
        let mut all = HashMap::new();
        if wanted(&namespaces, APPEARANCE) {
            all.insert(APPEARANCE.to_owned(), self.appearance().await?);
        }
        Ok(all)
    }

    async fn read(&self, namespace: &str, key: &str) -> Result<OwnedValue, PortalError> {
        let not_found = || PortalError::NotFound(format!("{namespace} {key}"));
        if namespace != APPEARANCE {
            return Err(not_found());
        }
        self.appearance().await?.remove(key).ok_or_else(not_found)
    }

    #[zbus(signal)]
    async fn setting_changed(
        emitter: &SignalEmitter<'_>,
        namespace: &str,
        key: &str,
        value: zvariant::Value<'_>,
    ) -> zbus::Result<()>;

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The portal's description of this backend (installed in the portal's directory) names the
    /// bus name settingsd owns and this interface; the desktop's portal configuration picks it.
    #[test]
    fn portal_files_name_this_backend() {
        let portal = include_str!("../../../data/portal/stormdesk.portal");
        assert!(portal.contains(&format!(
            "DBusName={}\n",
            stormdesk_proto::settings::BUS_NAME
        )));
        assert!(portal.contains("Interfaces=org.freedesktop.impl.portal.Settings;"));
        let conf = include_str!("../../../data/portal/stormdesk-portals.conf");
        assert!(conf.contains("org.freedesktop.impl.portal.Settings=stormdesk"));
    }

    #[test]
    fn namespaces() {
        assert!(wanted(&[], APPEARANCE));
        assert!(wanted(&["org.freedesktop.*".into()], APPEARANCE));
        assert!(wanted(&[APPEARANCE.into()], APPEARANCE));
        assert!(!wanted(&["org.other".into()], APPEARANCE));
        assert!(!wanted(
            &["org.freedesktop.appearance.x".into()],
            APPEARANCE
        ));
    }

    #[test]
    fn values() {
        assert_eq!(color_scheme("dark"), 1);
        assert_eq!(color_scheme("light"), 2);
        let (r, g, b) = accent_color("light");
        let a = stormdesk_theme::palette(stormdesk_theme::Variant::Light, Accent::default()).accent;
        assert_eq!((r * 255.0).round() as u8, a.0);
        assert_eq!((g * 255.0).round() as u8, a.1);
        assert_eq!((b * 255.0).round() as u8, a.2);
    }
}
