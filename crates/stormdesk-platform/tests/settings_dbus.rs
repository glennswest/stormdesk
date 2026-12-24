//! SET-003, SET-008: a setting stored from one of our windows comes back as a change, and one that is
//! refused is an error. A stand-in for settingsd serves its interface over a socket pair.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use stormdesk_platform::settings::{follow, store};
use stormdesk_proto::settings::{INTERFACE, OBJECT_PATH, key};
use zbus::fdo;
use zbus::object_server::SignalEmitter;

const SCHEME: &str = "appearance.color-scheme";

struct Settings(String);

#[zbus::interface(name = "org.stormdesk.Settings1")]
impl Settings {
    async fn get(&self, _id: &str) -> String {
        self.0.clone()
    }

    async fn set(
        &mut self,
        id: &str,
        value: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        if key(id).and_then(|k| k.parse(value)).is_none() {
            return Err(fdo::Error::InvalidArgs(value.into()));
        }
        self.0 = value.into();
        Self::changed(&emitter, id, value).await?;
        Ok(())
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, id: &str, value: &str) -> zbus::Result<()>;
}

#[tokio::test]
async fn set_008_a_stored_scheme_comes_back() {
    assert_eq!(INTERFACE, "org.stormdesk.Settings1");
    let (a, b) = tokio::net::UnixStream::pair().unwrap();
    let server = zbus::connection::Builder::unix_stream(a)
        .server(zbus::Guid::generate())
        .unwrap()
        .p2p()
        .serve_at(OBJECT_PATH, Settings("light".into()))
        .unwrap()
        .build();
    let client = zbus::connection::Builder::unix_stream(b).p2p().build();
    let (server, client) = tokio::join!(server, client);
    let (_server, client) = (server.unwrap(), client.unwrap());

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let conn = client.clone();
    let follower =
        tokio::spawn(async move { follow(&conn, &[SCHEME], move |v| tx.send(v).is_ok()).await });
    let mut next = async || {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
    };
    let is = |v: &str| vec![(SCHEME.to_owned(), v.to_owned())];
    assert_eq!(next().await, is("light"));
    store(&client, SCHEME, "dark").await.unwrap();
    assert_eq!(next().await, is("dark"));
    assert!(store(&client, SCHEME, "purple").await.is_err());
    store(&client, SCHEME, "light").await.unwrap();
    assert_eq!(next().await, is("light"));
    follower.abort();
}
