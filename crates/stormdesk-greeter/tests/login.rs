//! The greeter program on the headless compositor, with this test as the login daemon
//! (LOGIN-001, LOGIN-005): it fills the screen and has the keyboard, and what is typed arrives.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use stormdesk_compositor::headless::Headless;
use stormdesk_proto::PROTO_VERSION;
use stormdesk_proto::ipc::{read_frame, write_frame};
use stormdesk_proto::login::{GreeterRequest, LOGIN_SOCKET_ENV, LoginReply, Person};

const LIMIT: Duration = Duration::from_secs(20);
const BTN_LEFT: u32 = 0x110;
const KEY_A: u32 = 30;
const KEY_B: u32 = 48;
const KEY_ENTER: u32 = 28;

fn wait(comp: &mut Headless, rx: &mpsc::Receiver<GreeterRequest>) -> GreeterRequest {
    let end = std::time::Instant::now() + LIMIT;
    loop {
        if let Ok(r) = rx.try_recv() {
            return r;
        }
        assert!(std::time::Instant::now() < end, "the greeter never asked");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
}

fn type_password(comp: &mut Headless) {
    for key in [KEY_A, KEY_B, KEY_ENTER] {
        comp.state_mut().key(key, true, 1);
        comp.state_mut().key(key, false, 2);
        comp.dispatch(Duration::from_millis(20)).unwrap();
    }
}

fn shot(comp: &Headless, name: &str) {
    let Some(dir) = std::env::var_os("STORMDESK_SHOTS") else {
        return;
    };
    let s = comp.state().screenshot();
    let mut ppm = format!("P6\n{} {}\n255\n", s.width, s.height).into_bytes();
    for p in s.bytes.chunks(4) {
        if let [b, g, r, _] = p {
            ppm.extend([*r, *g, *b]);
        }
    }
    std::fs::write(Path::new(&dir).join(name), ppm).unwrap();
}

#[test]
fn a_login() {
    let dir = std::env::temp_dir().join(format!("stormdesk-greeter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("login.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (tx, rx) = mpsc::channel();
    let daemon = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut tries = 0;
        while let Ok(r) = read_frame::<_, GreeterRequest>(&mut s) {
            let reply = match &r {
                GreeterRequest::Hello { .. } => LoginReply::Welcome {
                    proto_version: PROTO_VERSION,
                    host: "storm-one".into(),
                    people: vec![Person {
                        name: "ann".into(),
                        full_name: "Ann Lee".into(),
                    }],
                },
                _ => {
                    tries += 1;
                    if tries == 1 {
                        LoginReply::Refused { wait_seconds: 0 }
                    } else {
                        LoginReply::Accepted
                    }
                }
            };
            write_frame(&mut s, &reply).unwrap();
            if tx.send(r).is_err() {
                return;
            }
        }
    });

    let mut comp = Headless::new((1280, 800)).unwrap();
    let stream = OwnedFd::from(comp.connect().unwrap());
    let mut child = Command::new(env!("CARGO_BIN_EXE_stormdesk-greeter"))
        .env("WAYLAND_SOCKET", "0")
        .env(LOGIN_SOCKET_ENV, &socket)
        .env_remove("STORMDESK_COMPOSITOR_SOCKET")
        .stdin(Stdio::from(stream))
        .spawn()
        .unwrap();
    assert!(matches!(wait(&mut comp, &rx), GreeterRequest::Hello { .. }));
    let full = comp
        .run_until(LIMIT, |s| {
            s.windows().iter().any(|w| {
                (w.geometry.x, w.geometry.y, w.geometry.w, w.geometry.h) == (0, 0, 1280, 800)
            })
        })
        .unwrap();
    assert!(full, "it fills the screen: {:?}", comp.state().windows());
    comp.run_until(Duration::from_millis(500), |_| false)
        .unwrap();
    shot(&comp, "greeter.ppm");

    // This test launched it, not the compositor, so it has no token: click for the keyboard, on
    // the empty top corner. The password field has the focus.
    comp.state_mut().pointer_motion((20.0, 20.0), 1);
    comp.state_mut().pointer_button(BTN_LEFT, true, 2);
    comp.state_mut().pointer_button(BTN_LEFT, false, 3);
    assert!(comp.run_until(LIMIT, |s| s.focused().is_some()).unwrap());
    comp.run_until(Duration::from_millis(200), |_| false)
        .unwrap();
    let ab = GreeterRequest::Login {
        name: "ann".into(),
        password: "ab".into(),
    };
    type_password(&mut comp);
    assert!(wait(&mut comp, &rx) == ab, "the first try");
    comp.run_until(Duration::from_millis(500), |_| false)
        .unwrap();
    shot(&comp, "greeter-refused.ppm");
    // The field is empty again and has the focus.
    type_password(&mut comp);
    assert!(wait(&mut comp, &rx) == ab, "the second try");
    child.kill().unwrap();
    child.wait().unwrap();
    daemon.join().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
