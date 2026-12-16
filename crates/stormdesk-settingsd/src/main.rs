//! org.stormdesk.Settings1 (ADR-0006, specs/settings.md).
//! Status: store with schema, admin locks and TOML I/O; D-Bus Get/Set. Change signals and file
//! watching are E8 work.

mod store;

use std::path::PathBuf;
use std::sync::Arc;

use stormdesk_proto::settings::{Value, key};
use tokio::sync::Mutex;
use zbus::fdo;

#[derive(Debug)]
struct Service {
    store: Arc<Mutex<store::Store>>,
    user_file: PathBuf,
}

fn render(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Str(s) => s.clone(),
    }
}

fn parse_for(id: &str, raw: &str) -> Option<Value> {
    use stormdesk_proto::settings::Kind;
    match key(id)?.kind {
        Kind::Bool => raw.parse().ok().map(Value::Bool),
        Kind::Int { .. } => raw.parse().ok().map(Value::Int),
        Kind::Choice(_) | Kind::Str => Some(Value::Str(raw.into())),
    }
}

#[zbus::interface(name = "org.stormdesk.Settings1")]
impl Service {
    async fn get(&self, id: &str) -> fdo::Result<String> {
        let s = self.store.lock().await;
        s.get(id)
            .map(|v| render(&v))
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))
    }

    async fn set(&self, id: &str, value: &str) -> fdo::Result<()> {
        let v = parse_for(id, value).ok_or_else(|| fdo::Error::InvalidArgs(id.into()))?;
        let mut s = self.store.lock().await;
        s.set(id, v)
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        if let Some(dir) = self.user_file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| fdo::Error::IOError(e.to_string()))?;
        }
        std::fs::write(&self.user_file, s.user_toml())
            .map_err(|e| fdo::Error::IOError(e.to_string()))?;
        Ok(())
    }
}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let mut st = store::Store::default();
    if let Ok(rd) = std::fs::read_dir("/etc/stormdesk/settings.d") {
        let mut files: Vec<_> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
        files.sort();
        for f in files
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        {
            if let Err(e) = st.load_admin(&std::fs::read_to_string(f)?) {
                tracing::warn!(file = %f.display(), %e, "ignoring admin settings file");
            }
        }
    }
    let user_file = config_home().join("stormdesk/settings.toml");
    if let Ok(text) = std::fs::read_to_string(&user_file)
        && let Err(e) = st.load_user(&text)
    {
        tracing::warn!(%e, "user settings invalid; using defaults");
    }

    let svc = Service {
        store: Arc::new(Mutex::new(st)),
        user_file,
    };
    let _conn = zbus::connection::Builder::session()?
        .name("org.stormdesk.Settings1")?
        .serve_at("/org/stormdesk/Settings1", svc)?
        .build()
        .await?;
    tracing::info!("stormdesk-settingsd running");
    tokio::signal::ctrl_c().await?;
    Ok(())
}
