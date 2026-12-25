//! SESS-008: the bus, by the clients that our programs use.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use rustix::process::{Pid, Signal, kill_process};
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, connection};

const LIMIT: Duration = Duration::from_secs(20);

struct Bus {
    child: Child,
    dir: PathBuf,
}

impl Bus {
    fn start(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("stormdesk-bus-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // One that nobody listens on is left of an earlier session.
        drop(UnixListener::bind(dir.join("bus")).unwrap());
        let child = Command::new(env!("CARGO_BIN_EXE_stormdesk-bus"))
            .arg("--socket")
            .arg(dir.join("bus"))
            .spawn()
            .unwrap();
        let bus = Self { child, dir };
        let end = Instant::now() + LIMIT;
        while !answers(&bus.socket()) {
            assert!(Instant::now() < end, "the bus does not listen");
            std::thread::sleep(Duration::from_millis(10));
        }
        bus
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("bus")
    }

    fn client(&self) -> connection::Builder<'static> {
        let address = format!("unix:path={}", self.socket().display());
        connection::Builder::address(address.as_str())
            .unwrap()
            .method_timeout(LIMIT)
    }
}

/// Whether a bus answers on `socket`. That somebody listens is not enough: a program that another
/// test starts at this moment holds the listener that was dropped above until it runs.
fn answers(socket: &Path) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    // Which ways to log in there are; any answer will do.
    stream.write_all(b"\0AUTH\r\n").is_ok() && matches!(stream.read(&mut [0; 64]), Ok(1..))
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Echo;

#[zbus::interface(name = "org.stormdesk.Test1")]
impl Echo {
    async fn say(
        &self,
        text: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<String> {
        Self::said(&emitter, &text).await?;
        Ok(text)
    }

    #[zbus(signal)]
    async fn said(emitter: &SignalEmitter<'_>, text: &str) -> zbus::Result<()>;
}

const NAME: &str = "org.stormdesk.Test";
const PATH: &str = "/org/stormdesk/Test";

async fn proxy(conn: &Connection) -> zbus::Proxy<'static> {
    zbus::Proxy::new(conn, NAME, PATH, "org.stormdesk.Test1")
        .await
        .unwrap()
}

/// SESS-008-a: calls and signals between two programs, and the end of one is told to the other.
#[tokio::test]
async fn sess_008_a_calls_signals_and_names() {
    let bus = Bus::start("calls");
    let service = bus.client().name(NAME).unwrap();
    let service = service.serve_at(PATH, Echo).unwrap().build().await.unwrap();
    let conn = bus.client().build().await.unwrap();
    let echo = proxy(&conn).await;

    let mut said = echo.receive_signal("Said").await.unwrap();
    let answer: String = echo.call("Say", &("hello",)).await.unwrap();
    assert_eq!(answer, "hello");
    let signal = tokio::time::timeout(LIMIT, said.next()).await.unwrap();
    let text: String = signal.unwrap().body().deserialize().unwrap();
    assert_eq!(text, "hello");

    // Somebody else has the name, as for a second settings service.
    let names = DBusProxy::new(&conn).await.unwrap();
    let asked = names
        .request_name(
            NAME.try_into().unwrap(),
            RequestNameFlags::DoNotQueue.into(),
        )
        .await
        .unwrap();
    assert_eq!(asked, RequestNameReply::Exists);

    let mut owners = echo.receive_owner_changed().await.unwrap();
    service.close().await.unwrap();
    let gone = tokio::time::timeout(LIMIT, owners.next()).await.unwrap();
    assert!(gone.unwrap().is_none(), "the service is gone");
    let failed = echo.call::<_, _, String>("Say", &("again",)).await;
    assert!(failed.is_err(), "nobody answers, and that is said");
}

/// SESS-008-b: an ended session leaves no socket.
#[test]
fn sess_008_b_the_socket_goes_with_it() {
    let mut bus = Bus::start("ends");
    let pid = Pid::from_child(&bus.child);
    kill_process(pid, Signal::TERM).unwrap();
    assert!(bus.child.wait().unwrap().success());
    assert!(!bus.socket().exists());
}

fn stand_in(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// SESS-002-d: a session without a bus starts this one, gives its address to its programs and
/// ends it.
#[test]
fn sess_002_d_a_session_starts_it() {
    let dir = std::env::temp_dir().join(format!("stormdesk-bus-session-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let seen = dir.join("seen");
    let programs = stormdesk_session::Programs {
        bus: Some(env!("CARGO_BIN_EXE_stormdesk-bus").into()),
        systemctl: None,
        settingsd: stand_in(
            &dir,
            "settingsd",
            &format!(
                "[ -S '{0}/bus' ] && echo \"$DBUS_SESSION_BUS_ADDRESS\" > '{0}/new' && mv '{0}/new' '{1}'\nexec sleep 60",
                dir.display(),
                seen.display()
            ),
        ),
        compositor: stand_in(
            &dir,
            "compositor",
            &format!(
                "echo WAYLAND_DISPLAY=wl-5\nuntil [ -e '{}' ]; do sleep 0.02; done",
                seen.display()
            ),
        ),
        shell: "shell".into(),
        notifyd: stand_in(&dir, "notifyd", "exec sleep 60"),
        backend: "headless".into(),
    };
    let mut session = stormdesk_session::Session::new();
    session.run(&programs, &dir, None, &[]).unwrap();
    session.stop();
    let address = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(address.trim(), format!("unix:path={}/bus", dir.display()));
    assert!(!dir.join("bus").exists(), "it ended with the session");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What a session tells a bus it was given (SESS-003) is a call this one refuses: it starts no
/// services. A session does not ask it.
#[tokio::test]
async fn it_starts_no_services() {
    let bus = Bus::start("services");
    let conn = bus.client().build().await.unwrap();
    let names = DBusProxy::new(&conn).await.unwrap();
    let env = HashMap::from([("WAYLAND_DISPLAY", "wl-1")]);
    assert!(names.update_activation_environment(env).await.is_err());
    let missing = proxy(&conn).await;
    let failed = missing.call::<_, _, String>("Say", &("x",)).await;
    assert!(
        matches!(failed, Err(zbus::Error::MethodError(name, ..)) if name.ends_with(".ServiceUnknown"))
    );
}
