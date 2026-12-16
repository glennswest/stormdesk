//! Desktop Notifications Specification 1.2 server (specs/notifications.md, NOTIF-001/005/007).
//!
//! Status: D-Bus interface, ID allocation, replace semantics, history store (in memory), markup
//! sanitizer. Persistence of history across restarts and the shell popup feed are E6 work.

mod markup;

use std::collections::{HashMap, VecDeque};

use zbus::object_server::SignalEmitter;
use zbus::zvariant::Value;

const HISTORY_LIMIT: usize = 200;

/// Reasons for NotificationClosed, per the spec.
#[derive(Debug, Clone, Copy)]
#[repr(u32)]
enum CloseReason {
    #[allow(dead_code)]
    Expired = 1,
    #[allow(dead_code)]
    Dismissed = 2,
    Closed = 3,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // fields read by the popup feed in E6
struct Notification {
    id: u32,
    app_name: String,
    summary: String,
    body: String,
    actions: Vec<(String, String)>,
    urgency: u8,
    expire_timeout: i32,
}

#[derive(Debug, Default)]
struct Server {
    next_id: u32,
    active: HashMap<u32, Notification>,
    history: VecDeque<Notification>,
}

impl Server {
    fn allocate(&mut self, replaces_id: u32) -> u32 {
        if replaces_id != 0 && self.active.contains_key(&replaces_id) {
            return replaces_id;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    async fn get_capabilities(&self) -> Vec<&'static str> {
        vec![
            "body",
            "body-markup",
            "body-hyperlinks",
            "actions",
            "icon-static",
            "persistence",
        ]
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &mut self,
        app_name: String,
        replaces_id: u32,
        _app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, Value<'_>>,
        expire_timeout: i32,
    ) -> u32 {
        let id = self.allocate(replaces_id);
        let urgency = match hints.get("urgency") {
            Some(Value::U8(u)) => *u,
            _ => 1,
        };
        let actions = actions
            .chunks(2)
            .filter_map(|c| match c {
                [k, label] => Some((k.clone(), label.clone())),
                _ => None,
            })
            .collect();
        let n = Notification {
            id,
            app_name,
            summary,
            body: markup::sanitize(&body),
            actions,
            urgency,
            expire_timeout,
        };
        tracing::info!(id, app = %n.app_name, summary = %n.summary, urgency, "notify");
        self.history.push_front(n.clone());
        self.history.truncate(HISTORY_LIMIT);
        self.active.insert(id, n);
        id
    }

    async fn close_notification(
        &mut self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        if self.active.remove(&id).is_some() {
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

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let _conn = zbus::connection::Builder::session()?
        .name("org.freedesktop.Notifications")?
        .serve_at("/org/freedesktop/Notifications", Server::default())?
        .build()
        .await?;
    tracing::info!("stormdesk-notifyd running");
    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_start_at_one_and_replace() {
        let mut s = Server::default();
        let a = s.allocate(0);
        assert_eq!(a, 1);
        s.active.insert(
            a,
            Notification {
                id: a,
                app_name: String::new(),
                summary: String::new(),
                body: String::new(),
                actions: vec![],
                urgency: 1,
                expire_timeout: -1,
            },
        );
        assert_eq!(s.allocate(a), a);
        assert_eq!(s.allocate(99), 2);
    }
}
