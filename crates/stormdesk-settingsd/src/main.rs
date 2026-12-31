//! org.stormdesk.Settings1 (ADR-0006, specs/settings.md): the typed store with admin defaults and
//! locks, `Get`/`Set` over D-Bus, and a `Changed` signal after each stored change (SET-003) so
//! components apply settings live. Edits made to the files while it runs are not picked up.
//!
//! THEME-004: it also exports the theme's colours for other toolkits ([`exports`]) and serves
//! the colour scheme to the settings portal ([`portal`]), following `appearance.color-scheme`.

mod exports;
mod portal;
mod store;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use stormdesk_proto::settings::{self, Value, key};
use tokio::sync::Mutex;
use zbus::fdo;
use zbus::object_server::SignalEmitter;

#[derive(Debug)]
struct Service {
    store: Arc<Mutex<store::Store>>,
    user_file: PathBuf,
    /// Where the toolkit colour files go (THEME-004).
    config_home: PathBuf,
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
            .map(|v| v.to_string())
            .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))
    }

    /// Store `value` for `id`, then announce it with `Changed` (SET-003: live once stored).
    async fn set(
        &self,
        id: &str,
        value: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> fdo::Result<()> {
        let k = key(id).ok_or_else(|| fdo::Error::InvalidArgs(format!("unknown key {id}")))?;
        let v = k
            .parse(value)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("invalid value for {id}")))?;
        let effective = {
            let mut s = self.store.lock().await;
            set_and_persist(&mut s, &self.user_file, id, v)?;
            s.get(id)
                .map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?
        };
        Self::changed(&emitter, id, &effective.to_string()).await?;
        if [portal::SCHEME_KEY, settings::HIGH_CONTRAST].contains(&id) {
            let store = self.store.lock().await;
            let colours = exports::Colours::of(&store);
            drop(store);
            exports::write(&self.config_home, colours);
            let portal = SignalEmitter::new(conn, portal::PATH)?;
            portal::Portal::colours_changed(&portal, colours).await?;
        }
        Ok(())
    }

    /// `id` now has `value` (its effective value, in text form).
    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, id: &str, value: &str) -> zbus::Result<()>;
}

/// Load the user file into `store`. A file that does not load is moved aside to
/// `settings.toml.rejected-<seconds since the epoch>` before anything can write over it, so the
/// next `Set` cannot destroy the user's other values (#57). Returns where it was moved.
fn load_user_file(store: &mut store::Store, path: &Path) -> std::io::Result<Option<PathBuf>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let Err(e) = store.load_user(&text) else {
        return Ok(None);
    };
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".rejected-{secs}"));
    let mut aside = PathBuf::from(&name);
    let mut n = 1;
    while aside.exists() {
        let mut numbered = name.clone();
        numbered.push(format!("-{n}"));
        aside = PathBuf::from(numbered);
        n += 1;
    }
    std::fs::rename(path, &aside)?;
    tracing::warn!(
        %e,
        file = %path.display(),
        moved_to = %aside.display(),
        "user settings file rejected; moved aside, starting from defaults"
    );
    Ok(Some(aside))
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
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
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
    // If a rejected file cannot be moved aside, stop rather than serve a Set that would
    // overwrite it.
    load_user_file(&mut st, &user_file)
        .map_err(|e| anyhow::anyhow!("user settings file {}: {e}", user_file.display()))?;

    let config_home = config_home();
    exports::write(&config_home, exports::Colours::of(&st));
    let store = Arc::new(Mutex::new(st));
    let svc = Service {
        store: store.clone(),
        user_file,
        config_home,
    };
    let _conn = zbus::connection::Builder::session()?
        .name(settings::BUS_NAME)?
        .serve_at(settings::OBJECT_PATH, svc)?
        .serve_at(portal::PATH, portal::Portal { store })?
        .build()
        .await?;
    tracing::info!("stormdesk-settingsd running");
    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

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
        set_and_persist(&mut st, &file, "panel.height", Value::Int(48)).unwrap();
        assert_eq!(st.get("panel.height").unwrap(), Value::Int(48));
        let mut reread = store::Store::default();
        reread
            .load_user(&std::fs::read_to_string(&file).unwrap())
            .unwrap();
        assert_eq!(reread.get("panel.height").unwrap(), Value::Int(48));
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
        set_and_persist(&mut st, &file, "panel.height", Value::Int(48)).unwrap();
        let before = std::fs::read_to_string(&file).unwrap();
        // A user file whose directory is a regular file cannot be written.
        let blocked = dir.join("not-a-dir");
        std::fs::write(&blocked, "").unwrap();
        let err = set_and_persist(
            &mut st,
            &blocked.join("settings.toml"),
            "panel.height",
            Value::Int(56),
        );
        assert!(matches!(err, Err(fdo::Error::IOError(_))));
        assert_eq!(st.get("panel.height").unwrap(), Value::Int(48));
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

    /// #57: a rejected user file is moved aside, and the next Set does not write over it.
    #[test]
    fn rejected_user_file_is_kept() {
        let dir = scratch("rejected");
        let file = dir.join("settings.toml");
        let bad = "panel.height = 48\nnonsense.key = 1\n";
        std::fs::write(&file, bad).unwrap();
        let mut st = store::Store::default();
        let aside = load_user_file(&mut st, &file).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), bad);
        assert!(!file.exists());
        assert_eq!(st.get("panel.height").unwrap(), Value::Int(40));
        set_and_persist(&mut st, &file, "panel.height", Value::Int(32)).unwrap();
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), bad);
        // A second rejection the same second gets its own name.
        std::fs::write(&file, bad).unwrap();
        let again = load_user_file(&mut store::Store::default(), &file)
            .unwrap()
            .unwrap();
        assert_ne!(again, aside);
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), bad);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn valid_or_missing_user_file_stays() {
        let dir = scratch("valid");
        let file = dir.join("settings.toml");
        let mut st = store::Store::default();
        assert_eq!(load_user_file(&mut st, &file).unwrap(), None);
        std::fs::write(&file, "panel.height = 48\n").unwrap();
        assert_eq!(load_user_file(&mut st, &file).unwrap(), None);
        assert!(file.exists());
        assert_eq!(st.get("panel.height").unwrap(), Value::Int(48));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// #56, SET-003: a stored change is announced with `Changed`; a refused one is not.
    #[tokio::test]
    async fn set_emits_changed_over_dbus() {
        use futures_util::StreamExt as _;

        let dir = scratch("dbus");
        let store = Arc::new(Mutex::new(store::Store::default()));
        let svc = Service {
            store: store.clone(),
            user_file: dir.join("settings.toml"),
            config_home: dir.clone(),
        };
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(guid)
            .unwrap()
            .p2p()
            .serve_at(settings::OBJECT_PATH, svc)
            .unwrap()
            .serve_at(portal::PATH, portal::Portal { store })
            .unwrap()
            .build();
        let client = zbus::connection::Builder::unix_stream(b).p2p().build();
        let (server, client) = tokio::join!(server, client);
        let (_server, client) = (server.unwrap(), client.unwrap());

        let proxy = zbus::Proxy::new(
            &client,
            settings::BUS_NAME,
            settings::OBJECT_PATH,
            settings::INTERFACE,
        )
        .await
        .unwrap();
        let mut changed = proxy.receive_signal("Changed").await.unwrap();

        let get = |id: &'static str| {
            let proxy = proxy.clone();
            async move { proxy.call::<_, _, String>("Get", &(id,)).await }
        };
        assert_eq!(get("panel.edge").await.unwrap(), "bottom");
        assert!(
            proxy
                .call::<_, _, ()>("Set", &("panel.edge", "middle"))
                .await
                .is_err()
        );
        proxy
            .call::<_, _, ()>("Set", &("panel.edge", "top"))
            .await
            .unwrap();
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), changed.next())
            .await
            .unwrap()
            .unwrap();
        let (id, value): (String, String) = msg.body().deserialize().unwrap();
        assert_eq!((id.as_str(), value.as_str()), ("panel.edge", "top"));
        assert_eq!(get("panel.edge").await.unwrap(), "top");

        // THEME-004: the portal reads the colour scheme, follows a change with SettingChanged,
        // and the toolkit colour files follow it.
        let portal = zbus::Proxy::new(
            &client,
            settings::BUS_NAME,
            portal::PATH,
            "org.freedesktop.impl.portal.Settings",
        )
        .await
        .unwrap();
        let read = |key: &'static str| {
            let portal = portal.clone();
            async move {
                portal
                    .call::<_, _, zbus::zvariant::OwnedValue>("Read", &(portal::APPEARANCE, key))
                    .await
            }
        };
        assert_eq!(
            u32::try_from(read("color-scheme").await.unwrap()).unwrap(),
            2
        );
        let accent = <(f64, f64, f64)>::try_from(zbus::zvariant::Value::from(
            read("accent-color").await.unwrap(),
        ))
        .unwrap();
        assert_eq!(
            accent,
            portal::accent_color(exports::Colours::of(&store::Store::default()))
        );
        assert!(read("no-such-key").await.is_err());
        let all: HashMap<String, HashMap<String, zbus::zvariant::OwnedValue>> = portal
            .call("ReadAll", &(vec!["org.freedesktop.*"],))
            .await
            .unwrap();
        assert_eq!(all[portal::APPEARANCE].len(), 3);
        let none: HashMap<String, HashMap<String, zbus::zvariant::OwnedValue>> =
            portal.call("ReadAll", &(vec!["org.other"],)).await.unwrap();
        assert!(none.is_empty());

        let mut setting_changed = portal.receive_signal("SettingChanged").await.unwrap();
        proxy
            .call::<_, _, ()>("Set", &("appearance.color-scheme", "dark"))
            .await
            .unwrap();
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), setting_changed.next())
            .await
            .unwrap()
            .unwrap();
        let (ns, key, value): (String, String, zbus::zvariant::OwnedValue) =
            msg.body().deserialize().unwrap();
        assert_eq!(
            (ns.as_str(), key.as_str()),
            (portal::APPEARANCE, "color-scheme")
        );
        assert_eq!(u32::try_from(value).unwrap(), 1);
        assert_eq!(
            u32::try_from(read("color-scheme").await.unwrap()).unwrap(),
            1
        );
        // THEME-007: and the contrast.
        assert_eq!(u32::try_from(read("contrast").await.unwrap()).unwrap(), 0);
        let gtk = std::fs::read_to_string(dir.join("gtk-4.0/gtk.css")).unwrap();
        assert!(gtk.contains(&format!(
            "window_bg_color {};",
            stormdesk_theme::DARK.surface[0].to_hex()
        )));
        proxy
            .call::<_, _, ()>("Set", &(settings::HIGH_CONTRAST, "true"))
            .await
            .unwrap();
        assert_eq!(u32::try_from(read("contrast").await.unwrap()).unwrap(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
