//! #56: the shell reads its settings from settingsd's interface and follows its `Changed` signal.
//! A stand-in for settingsd serves `org.stormdesk.Settings1` over a socket pair (no session bus).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::time::Duration;

use stormdesk_proto::settings::{INTERFACE, OBJECT_PATH};
use stormdesk_shell::settings::{Edge, ShellSettings, follow};
use zbus::object_server::SignalEmitter;

/// Answers Get from a table, like settingsd with these values stored.
struct Stored(HashMap<&'static str, &'static str>);

#[zbus::interface(name = "org.stormdesk.Settings1")]
impl Stored {
    async fn get(&self, id: &str) -> zbus::fdo::Result<String> {
        self.0
            .get(id)
            .map(|v| (*v).to_string())
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(id.into()))
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, id: &str, value: &str) -> zbus::Result<()>;
}

/// The next settings the follower hands over.
async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ShellSettings>) -> ShellSettings {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn reads_stored_settings_then_follows_changes() {
    assert_eq!(INTERFACE, "org.stormdesk.Settings1");
    let stored = Stored(HashMap::from([
        ("appearance.color-scheme", "dark"),
        ("panel.height", "32"),
        ("panel.edge", "top"),
        ("window-list.all-workspaces", "false"),
    ]));
    let (a, b) = tokio::net::UnixStream::pair().unwrap();
    let server = zbus::connection::Builder::unix_stream(a)
        .server(zbus::Guid::generate())
        .unwrap()
        .p2p()
        .serve_at(OBJECT_PATH, stored)
        .unwrap()
        .build();
    let client = zbus::connection::Builder::unix_stream(b).p2p().build();
    let (server, client) = tokio::join!(server, client);
    let (server, client) = (server.unwrap(), client.unwrap());

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let follower = tokio::spawn(async move {
        follow(&client, ShellSettings::default(), move |s| {
            tx.send(s).is_ok()
        })
        .await
    });

    assert_eq!(
        next(&mut rx).await,
        ShellSettings {
            dark: true,
            panel_height: 32,
            edge: Edge::Top,
            all_workspaces: false,
        }
    );

    let iface = server
        .object_server()
        .interface::<_, Stored>(OBJECT_PATH)
        .await
        .unwrap();
    // A value the schema refuses changes nothing; the next good one comes through.
    Stored::changed(iface.signal_emitter(), "panel.edge", "middle")
        .await
        .unwrap();
    Stored::changed(iface.signal_emitter(), "panel.height", "48")
        .await
        .unwrap();
    let s = next(&mut rx).await;
    assert_eq!((s.panel_height, s.edge), (48, Edge::Top));
    follower.abort();
}
