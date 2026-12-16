//! org.stormdesk.Settings1 (ADR-0006, specs/settings.md).
//! Status: store with schema, admin locks and TOML I/O; D-Bus Get/Set. Change signals and file
//! watching are E8 work.

mod store;

use std::io::Write as _;
use std::path::{Path, PathBuf};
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

/// Replace `path` with `contents` so that a reader sees the old file or the new one, never a
/// partial write: write a temporary file in the same directory, sync it, rename it over `path`,
/// then sync the directory so the rename survives a crash.
fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("settings path has no file name"))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".tmp-{}", std::process::id()));
    let tmp = dir.join(tmp_name);
    fn write_sync_rename(
        tmp: &Path,
        path: &Path,
        dir: &Path,
        contents: &str,
    ) -> std::io::Result<()> {
        let mut f = std::fs::File::create(tmp)?;
        f.write_all(contents.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(tmp, path)?;
        std::fs::File::open(dir)?.sync_all()
    }
    let result = write_sync_rename(&tmp, path, dir, contents);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Set `id` to `v` and persist it. The live store changes only after the file is safely written:
/// a failed write leaves both the store and the file as they were (review finding 5fc251858667).
fn set_and_persist(
    store: &mut store::Store,
    user_file: &Path,
    id: &str,
    v: Value,
) -> fdo::Result<()> {
    let mut next = store.clone();
    next.set(id, v)
        .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
    write_atomic(user_file, &next.user_toml()).map_err(|e| fdo::Error::IOError(e.to_string()))?;
    *store = next;
    Ok(())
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
        set_and_persist(&mut s, &self.user_file, id, v)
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
            // An admin file that does not load stops the service: skipping it would drop its
            // locks and let user values through (fail open). The administrator fixes the file.
            st.load_admin(&std::fs::read_to_string(f)?)
                .map_err(|e| anyhow::anyhow!("admin settings file {}: {e}", f.display()))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the test's temp dir.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("settingsd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn set_persists_and_round_trips() {
        let dir = scratch("ok");
        let file = dir.join("stormdesk/settings.toml");
        let mut st = store::Store::default();
        set_and_persist(&mut st, &file, "workspaces.count", Value::Int(6)).unwrap();
        assert_eq!(st.get("workspaces.count").unwrap(), Value::Int(6));
        let mut reread = store::Store::default();
        reread
            .load_user(&std::fs::read_to_string(&file).unwrap())
            .unwrap();
        assert_eq!(reread.get("workspaces.count").unwrap(), Value::Int(6));
        // No temporary file left behind.
        assert_eq!(
            std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Review finding 5fc251858667: a failed write must not change the live value or the file.
    #[test]
    fn failed_write_changes_nothing() {
        let dir = scratch("fail");
        let file = dir.join("settings.toml");
        let mut st = store::Store::default();
        set_and_persist(&mut st, &file, "workspaces.count", Value::Int(6)).unwrap();
        let before = std::fs::read_to_string(&file).unwrap();
        // A user file whose directory is a regular file cannot be written.
        let blocked = dir.join("not-a-dir");
        std::fs::write(&blocked, "").unwrap();
        let err = set_and_persist(
            &mut st,
            &blocked.join("settings.toml"),
            "workspaces.count",
            Value::Int(8),
        );
        assert!(matches!(err, Err(fdo::Error::IOError(_))));
        assert_eq!(st.get("workspaces.count").unwrap(), Value::Int(6));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_value_changes_nothing() {
        let dir = scratch("invalid");
        let file = dir.join("settings.toml");
        let mut st = store::Store::default();
        assert!(set_and_persist(&mut st, &file, "panel.height", Value::Int(999)).is_err());
        assert!(!file.exists());
        assert_eq!(st.get("panel.height").unwrap(), Value::Int(40));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
