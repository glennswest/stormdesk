//! Extension manifests and capability checks (ADR-0004, specs/extensions.md EXT-001/002/004).
//! Status: manifest parsing and capability grants. The wasmtime host is E9 work.

use serde::Deserialize;
use std::collections::BTreeSet;

pub const API_VERSION: &str = "0.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Applet,
    Desklet,
    SearchProvider,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    Network,
    Clock,
    SystemStats,
    Notifications,
    LaunchApps,
    /// Read access to a path scope, e.g. `files:~/Documents`.
    Files(String),
}

impl Capability {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "network" => Self::Network,
            "clock" => Self::Clock,
            "system-stats" => Self::SystemStats,
            "notifications" => Self::Notifications,
            "launch-apps" => Self::LaunchApps,
            _ => Self::Files(s.strip_prefix("files:")?.to_string()),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct RawManifest {
    id: String,
    name: String,
    version: String,
    kind: Kind,
    api_version: String,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: Kind,
    pub capabilities: BTreeSet<Capability>,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("manifest parse: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("unsupported api-version {0}, host supports {API_VERSION}")]
    ApiVersion(String),
    #[error("unknown capability {0}")]
    UnknownCapability(String),
    #[error("invalid id {0}: use reverse-DNS, e.g. org.example.Weather")]
    BadId(String),
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let raw: RawManifest = toml::from_str(text)?;
        if raw.api_version != API_VERSION {
            return Err(ManifestError::ApiVersion(raw.api_version));
        }
        if raw.id.split('.').count() < 3
            || !raw
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return Err(ManifestError::BadId(raw.id));
        }
        let capabilities = raw
            .capabilities
            .iter()
            .map(|c| {
                Capability::parse(c).ok_or_else(|| ManifestError::UnknownCapability(c.clone()))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            id: raw.id,
            name: raw.name,
            version: raw.version,
            kind: raw.kind,
            capabilities,
        })
    }
}

/// EXT-004: a host call checks the grant; ungranted calls return `Denied`, never trap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Allowed,
    Denied,
}

#[derive(Debug, Default)]
pub struct Grants(BTreeSet<Capability>);

impl Grants {
    /// The user may grant only what the manifest declared.
    pub fn grant(&mut self, manifest: &Manifest, cap: Capability) -> bool {
        if manifest.capabilities.contains(&cap) {
            self.0.insert(cap);
            true
        } else {
            false
        }
    }

    pub fn check(&self, cap: &Capability) -> Access {
        if self.0.contains(cap) {
            Access::Allowed
        } else {
            Access::Denied
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEATHER: &str = r#"
id = "org.stormdesk.Weather"
name = "Weather"
version = "0.1.0"
kind = "desklet"
api-version = "0.1"
capabilities = ["network", "clock"]
"#;

    #[test]
    fn ext_001_parse() {
        let m = Manifest::parse(WEATHER).unwrap();
        assert_eq!(m.kind, Kind::Desklet);
        assert!(m.capabilities.contains(&Capability::Network));
    }

    #[test]
    fn ext_004_only_declared_and_granted() {
        let m = Manifest::parse(WEATHER).unwrap();
        let mut g = Grants::default();
        assert_eq!(g.check(&Capability::Network), Access::Denied);
        assert!(g.grant(&m, Capability::Network));
        assert_eq!(g.check(&Capability::Network), Access::Allowed);
        assert!(!g.grant(&m, Capability::LaunchApps));
        assert_eq!(g.check(&Capability::LaunchApps), Access::Denied);
    }

    #[test]
    fn rejects_wrong_api_and_caps() {
        assert!(Manifest::parse(&WEATHER.replace("\"0.1\"\n", "\"9.9\"\n")).is_err());
        assert!(Manifest::parse(&WEATHER.replace("\"clock\"", "\"root\"")).is_err());
    }
}
