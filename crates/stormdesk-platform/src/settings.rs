//! The user's settings in stormdesk's windows (SET-003): read from `stormdesk-settingsd` on the
//! session bus and followed through its `Changed` signal, so that a change shows without a restart.
//! Values are in their text form ([`stormdesk_proto::settings`]).

use std::future::Future;

use futures_util::{Stream, StreamExt as _};
use stormdesk_proto::settings::{BUS_NAME, INTERFACE, OBJECT_PATH};
use tracing::{debug, warn};

/// The light or dark scheme's key.
const COLOR_SCHEME: &str = "appearance.color-scheme";

/// Keys and their values.
pub type Values = Vec<(String, String)>;

/// Read `keys` from settingsd on `conn` and hand them to `on_change`, then every change settingsd
/// announces, of any key. A settingsd that starts later, or again, is read again. The first call
/// comes in any case, with no values where settingsd does not answer. Returns when the connection
/// closes or `on_change` returns false (nobody is listening any more).
pub async fn follow(
    conn: &zbus::Connection,
    keys: &[&str],
    on_change: impl FnMut(Values) -> bool,
) -> zbus::Result<()> {
    if conn.is_bus() {
        let owners = proxy(conn).await?.receive_owner_changed().await?;
        let starts = owners.map(|owner| owner.is_some());
        follow_starts(conn, keys, starts, on_change).await
    } else {
        follow_starts(conn, keys, futures_util::stream::pending(), on_change).await
    }
}

/// [`follow`], where `starts` says when settingsd has started (true) or ended.
pub async fn follow_starts(
    conn: &zbus::Connection,
    keys: &[&str],
    starts: impl Stream<Item = bool>,
    mut on_change: impl FnMut(Values) -> bool,
) -> zbus::Result<()> {
    let proxy = proxy(conn).await?;
    let mut starts = std::pin::pin!(starts);
    // Subscribe before reading, so a change between the two is not lost.
    let mut changed = proxy.receive_signal("Changed").await?;
    if !on_change(read(&proxy, keys).await) {
        return Ok(());
    }
    loop {
        let new = tokio::select! {
            msg = changed.next() => {
                let Some(msg) = msg else {
                    return Ok(());
                };
                let (id, raw): (String, String) = msg.body().deserialize()?;
                debug!(%id, %raw, "setting changed");
                vec![(id, raw)]
            }
            Some(started) = starts.next() => {
                if !started {
                    continue;
                }
                read(&proxy, keys).await
            }
        };
        if !on_change(new) {
            return Ok(());
        }
    }
}

/// Store `value` for `id`: settingsd announces it with `Changed` once it is stored.
pub async fn store(conn: &zbus::Connection, id: &str, value: &str) -> zbus::Result<()> {
    proxy(conn).await?.call("Set", &(id, value)).await
}

async fn proxy(conn: &zbus::Connection) -> zbus::Result<zbus::Proxy<'static>> {
    zbus::Proxy::new(conn, BUS_NAME, OBJECT_PATH, INTERFACE).await
}

async fn read(proxy: &zbus::Proxy<'_>, keys: &[&str]) -> Values {
    let mut values = Vec::new();
    for id in keys {
        match proxy.call::<_, _, String>("Get", &(*id,)).await {
            Ok(raw) => values.push(((*id).to_owned(), raw)),
            Err(e) => {
                warn!(%e, "settingsd did not answer; settings stay as they are until it does");
                break;
            }
        }
    }
    values
}

/// [`follow`] on the session bus, from a thread of its own; `on_change` is called there.
pub fn spawn_follower(
    keys: &'static [&'static str],
    on_change: impl FnMut(Values) -> bool + Send + 'static,
) -> std::io::Result<()> {
    on_a_thread(move || async move {
        let result = async {
            let conn = zbus::Connection::session().await?;
            follow(&conn, keys, on_change).await
        }
        .await;
        if let Err(e) = result {
            warn!(%e, "not following settingsd; settings stay as they are");
        }
    })
}

/// [`store`] on the session bus, from a thread of its own; `failed` is called there with the reason
/// where it is not stored.
pub fn spawn_store(
    id: &'static str,
    value: &'static str,
    failed: impl FnOnce(String) + Send + 'static,
) -> std::io::Result<()> {
    on_a_thread(move || async move {
        let result = async {
            let conn = zbus::Connection::session().await?;
            store(&conn, id, value).await
        }
        .await;
        if let Err(e) = result {
            warn!(%e, id, value, "not stored");
            failed(e.to_string());
        }
    })
}

/// Call `set` with whether the scheme is dark, now and at each change, on the thread that runs
/// Slint's event loop (THEME-009).
pub fn follow_color_scheme(set: impl Fn(bool) + Clone + Send + 'static) -> std::io::Result<()> {
    spawn_follower(&[COLOR_SCHEME], move |values| {
        let dark = values
            .iter()
            .rev()
            .find(|(id, _)| id == COLOR_SCHEME)
            .map(|(_, v)| v == "dark");
        let Some(dark) = dark else {
            return true;
        };
        let set = set.clone();
        // An error means the event loop has ended.
        slint::invoke_from_event_loop(move || set(dark)).is_ok()
    })
}

fn on_a_thread<F: Future<Output = ()>>(
    work: impl FnOnce() -> F + Send + 'static,
) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new()
        .name("settings".into())
        .spawn(move || runtime.block_on(work()))?;
    Ok(())
}
