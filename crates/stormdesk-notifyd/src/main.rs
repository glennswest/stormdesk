//! Desktop Notifications Specification 1.2 server (specs/notifications.md, NOTIF-001/003/007).
//!
//! What it does: the D-Bus interface, ID allocation and replacement, body markup sanitizing, and
//! expiry (NOTIF-003), which closes a notification with `NotificationClosed` reason 1. It shows
//! nothing on screen and keeps no history, so it advertises only the body capabilities: no
//! actions, icons or persistence (#55).

mod markup;

use std::collections::HashMap;
use std::time::Duration;

use zbus::object_server::SignalEmitter;
use zbus::zvariant::Value;

/// Where the server is on the bus.
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

/// What `GetCapabilities` returns: only what the server does.
const CAPABILITIES: &[&str] = &["body", "body-markup", "body-hyperlinks"];

/// NOTIF-003: how long a low or normal notification stays when the client leaves it to the server.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Urgency hint value for critical notifications.
const CRITICAL: u8 = 2;

/// Reasons for NotificationClosed, per the spec.
#[derive(Debug, Clone, Copy)]
#[repr(u32)]
enum CloseReason {
    Expired = 1,
    Closed = 3,
}

#[derive(Debug, Clone)]
struct Notification {
    app_name: String,
    summary: String,
    /// Bumped on every Notify, so a replaced notification's old timer does nothing.
    serial: u64,
}

#[derive(Debug, Default)]
struct Server {
    next_id: u32,
    next_serial: u64,
    active: HashMap<u32, Notification>,
}

/// NOTIF-003 and the spec's `expire_timeout`: `-1` leaves it to the server (5 s, never for
/// critical), `0` never expires, a positive value is milliseconds.
fn timeout_for(expire_timeout: i32, urgency: u8) -> Option<Duration> {
    match expire_timeout {
        0 => None,
        t if t > 0 => Some(Duration::from_millis(u64::from(t.unsigned_abs()))),
        _ if urgency >= CRITICAL => None,
        _ => Some(DEFAULT_TIMEOUT),
    }
}

impl Server {
    fn allocate(&mut self, replaces_id: u32) -> u32 {
        if replaces_id != 0 && self.active.contains_key(&replaces_id) {
            return replaces_id;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    /// Remove `id` if it is still the notification `serial` was given to. Returns whether it was.
    fn expire(&mut self, id: u32, serial: u64) -> bool {
        if self.active.get(&id).is_some_and(|n| n.serial == serial) {
            self.active.remove(&id);
            true
        } else {
            false
        }
    }
}

/// After `after`, close `id` as expired unless it was closed or replaced meanwhile.
fn schedule_expiry(conn: zbus::Connection, id: u32, serial: u64, after: Duration) {
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        let iface = match conn
            .object_server()
            .interface::<_, Server>(OBJECT_PATH)
            .await
        {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(%e, id, "expiry: notification server gone");
                return;
            }
        };
        let expired = iface.get_mut().await.expire(id, serial);
        if expired
            && let Err(e) =
                Server::notification_closed(iface.signal_emitter(), id, CloseReason::Expired as u32)
                    .await
        {
            tracing::warn!(%e, id, "sending NotificationClosed");
        }
    });
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    async fn get_capabilities(&self) -> Vec<&'static str> {
        CAPABILITIES.to_vec()
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &mut self,
        app_name: String,
        replaces_id: u32,
        _app_icon: String,
        summary: String,
        body: String,
        _actions: Vec<String>,
        hints: HashMap<String, Value<'_>>,
        expire_timeout: i32,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> u32 {
        let id = self.allocate(replaces_id);
        let urgency = match hints.get("urgency") {
            Some(Value::U8(u)) => *u,
            _ => 1,
        };
        self.next_serial += 1;
        let serial = self.next_serial;
        let body = markup::sanitize(&body);
        tracing::info!(id, app = %app_name, %summary, %body, urgency, "notify");
        self.active.insert(
            id,
            Notification {
                app_name,
                summary,
                serial,
            },
        );
        if let Some(after) = timeout_for(expire_timeout, urgency) {
            schedule_expiry(conn.clone(), id, serial, after);
        }
        id
    }

    async fn close_notification(
        &mut self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        if let Some(n) = self.active.remove(&id) {
            tracing::info!(id, app = %n.app_name, summary = %n.summary, "closed by the client");
            Self::notification_closed(&emitter, id, CloseReason::Closed as u32).await?;
        }
        Ok(())
    }

    async fn get_server_information(&self) -> (String, String, String, String) {
        (
            "stormdesk-notifyd".into(),
            "stormdesk".into(),
            env!("CARGO_PKG_VERSION").into(),
            "1.2".into(),
        )
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let _conn = zbus::connection::Builder::session()?
        .name("org.freedesktop.Notifications")?
        .serve_at(OBJECT_PATH, Server::default())?
        .build()
        .await?;
    tracing::info!("stormdesk-notifyd running");
    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt as _;

    fn note(serial: u64) -> Notification {
        Notification {
            app_name: String::new(),
            summary: String::new(),
            serial,
        }
    }

    #[test]
    fn ids_start_at_one_and_replace() {
        let mut s = Server::default();
        let a = s.allocate(0);
        assert_eq!(a, 1);
        s.active.insert(a, note(1));
        assert_eq!(s.allocate(a), a);
        assert_eq!(s.allocate(99), 2);
    }

    #[test]
    fn notif_003_timeouts() {
        assert_eq!(timeout_for(-1, 0), Some(DEFAULT_TIMEOUT));
        assert_eq!(timeout_for(-1, 1), Some(DEFAULT_TIMEOUT));
        assert_eq!(timeout_for(-1, CRITICAL), None);
        assert_eq!(timeout_for(0, 1), None);
        assert_eq!(
            timeout_for(1500, CRITICAL),
            Some(Duration::from_millis(1500))
        );
    }

    #[test]
    fn replaced_notification_ignores_old_timer() {
        let mut s = Server::default();
        s.active.insert(1, note(1));
        s.active.insert(1, note(2));
        assert!(!s.expire(1, 1));
        assert!(s.active.contains_key(&1));
        assert!(s.expire(1, 2));
        assert!(!s.active.contains_key(&1));
    }

    async fn connect() -> (zbus::Connection, zbus::Proxy<'static>) {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(OBJECT_PATH, Server::default())
            .unwrap()
            .build();
        let client = zbus::connection::Builder::unix_stream(b).p2p().build();
        let (server, client) = tokio::join!(server, client);
        let client = client.unwrap();
        let proxy = zbus::Proxy::new_owned(
            client,
            "org.freedesktop.Notifications",
            OBJECT_PATH,
            "org.freedesktop.Notifications",
        )
        .await
        .unwrap();
        (server.unwrap(), proxy)
    }

    async fn notify(proxy: &zbus::Proxy<'_>, replaces: u32, timeout: i32) -> u32 {
        let hints: HashMap<&str, Value<'_>> = HashMap::new();
        let actions: Vec<&str> = vec![];
        proxy
            .call(
                "Notify",
                &(
                    "app", replaces, "", "summary", "body", actions, hints, timeout,
                ),
            )
            .await
            .unwrap()
    }

    /// The next NotificationClosed: (id, reason).
    async fn next(closed: &mut zbus::proxy::SignalStream<'static>) -> (u32, u32) {
        let msg = tokio::time::timeout(Duration::from_secs(5), closed.next())
            .await
            .unwrap()
            .unwrap();
        msg.body().deserialize::<(u32, u32)>().unwrap()
    }

    /// #55: only what the server does is advertised.
    #[tokio::test]
    async fn capabilities_are_only_real_ones() {
        let (_server, proxy) = connect().await;
        let caps: Vec<String> = proxy.call("GetCapabilities", &()).await.unwrap();
        assert_eq!(caps, ["body", "body-markup", "body-hyperlinks"]);
    }

    /// #55, NOTIF-003: a notification with a timeout is closed with reason 1 (expired) when it
    /// runs out; one replaced meanwhile keeps its new timeout.
    #[tokio::test]
    async fn expire_timeout_closes_with_reason_expired() {
        let (_server, proxy) = connect().await;
        let mut closed = proxy.receive_signal("NotificationClosed").await.unwrap();

        let id = notify(&proxy, 0, 100).await;
        assert_eq!(next(&mut closed).await, (id, CloseReason::Expired as u32));

        // Replaced with no expiry before the first timer fires: the old timer must not close it.
        let id = notify(&proxy, 0, 200).await;
        assert_eq!(notify(&proxy, id, 0).await, id);
        let other = notify(&proxy, 0, 400).await;
        assert_eq!(
            next(&mut closed).await,
            (other, CloseReason::Expired as u32)
        );

        // Closing by the client says reason 3.
        proxy
            .call::<_, _, ()>("CloseNotification", &(id,))
            .await
            .unwrap();
        assert_eq!(next(&mut closed).await, (id, CloseReason::Closed as u32));
    }
}
