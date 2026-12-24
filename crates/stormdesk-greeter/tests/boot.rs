//! The boot screen and the log (specs/boot.md) on the headless compositor, with this test as the
//! login daemon: they fill the screen, ask for what they show and show it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use stormdesk_compositor::headless::Headless;
use stormdesk_proto::PROTO_VERSION;
use stormdesk_proto::ipc::{read_frame, write_frame};
use stormdesk_proto::login::{
    GreeterRequest, LOGIN_SOCKET_ENV, LogLine, LoginReply, Progress, Stage, TABS_ENV,
};
use stormdesk_theme::{DARK, Rgb};

const LIMIT: Duration = Duration::from_secs(20);

fn answer(request: &GreeterRequest) -> LoginReply {
    let stage = |name: &str, progress, reason: &str| Stage {
        name: name.into(),
        progress,
        reason: reason.into(),
    };
    match request {
        GreeterRequest::Hello { .. } => LoginReply::Welcome {
            proto_version: PROTO_VERSION,
            host: "storm-one".into(),
            people: Vec::new(),
        },
        GreeterRequest::Stages => LoginReply::Stages {
            stages: vec![
                stage("Hardware", Progress::Done, ""),
                stage("Storage", Progress::Done, ""),
                stage("Network", Progress::Failed, "no DHCP answer on eth0"),
                stage("System services", Progress::Working, ""),
                stage("Desktop", Progress::Waiting, ""),
            ],
            login_ready: false,
        },
        GreeterRequest::Log { from } => LoginReply::Log {
            lines: (*from..100)
                .take(60)
                .map(|i| LogLine {
                    time: i * 120,
                    level: if i % 10 == 3 { 3 } else { 6 },
                    source: "kernel".into(),
                    text: format!("line {i} of the log"),
                })
                .collect(),
            next: (from + 60).min(100),
        },
        other => panic!("{other:?}"),
    }
}

/// Run the program on `tab` until it has asked `times` times and shows something in `colour`.
fn run(tab: u8, times: usize, colour: Rgb, name: &str) -> Vec<GreeterRequest> {
    let dir = std::env::temp_dir().join(format!("stormdesk-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("login.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (tx, rx) = mpsc::channel();
    let daemon = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        while let Ok(r) = read_frame::<_, GreeterRequest>(&mut s) {
            if write_frame(&mut s, &answer(&r)).is_err() || tx.send(r).is_err() {
                return;
            }
        }
    });
    let mut comp = Headless::new((1280, 800)).unwrap();
    let stream = OwnedFd::from(comp.connect().unwrap());
    let mut child = Command::new(env!("CARGO_BIN_EXE_stormdesk-greeter"))
        .env("WAYLAND_SOCKET", "0")
        .env(LOGIN_SOCKET_ENV, &socket)
        .env(TABS_ENV, "1")
        .env("XDG_VTNR", tab.to_string())
        .env_remove("STORMDESK_COMPOSITOR_SOCKET")
        .stdin(Stdio::from(stream))
        .spawn()
        .unwrap();
    let Rgb(r, g, b) = colour;
    let wanted = u32::from_be_bytes([0xff, r, g, b]);
    let end = Instant::now() + LIMIT;
    let mut asked = Vec::new();
    let mut seen = false;
    while asked.len() < times || !seen {
        assert!(Instant::now() < end, "seen: {seen}, asked: {asked:?}");
        comp.run_until(Duration::from_millis(100), |_| false)
            .unwrap();
        asked.extend(rx.try_iter());
        let shot = comp.state().screenshot();
        // Below the bar with the tabs.
        seen = (60..800).any(|y| (0..1280).any(|x| shot.argb(x, y) == Some(wanted)));
    }
    assert!(comp.state().windows().iter().any(|w| {
        (w.geometry.x, w.geometry.y, w.geometry.w, w.geometry.h) == (0, 0, 1280, 800)
    }));
    if let Some(dir) = std::env::var_os("STORMDESK_SHOTS") {
        let s = comp.state().screenshot();
        let mut ppm = format!("P6\n{} {}\n255\n", s.width, s.height).into_bytes();
        for p in s.bytes.chunks(4) {
            if let [b, g, r, _] = p {
                ppm.extend([*r, *g, *b]);
            }
        }
        std::fs::write(Path::new(&dir).join(format!("{name}.ppm")), ppm).unwrap();
    }
    child.kill().unwrap();
    child.wait().unwrap();
    daemon.join().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    asked
}

/// BOOT-002, BOOT-003.
#[test]
fn the_boot_screen_shows_what_failed() {
    let asked = run(1, 3, DARK.error, "boot");
    assert!(asked[1..].iter().all(|r| *r == GreeterRequest::Stages));
}

/// BOOT-006: each line is asked for once.
#[test]
fn the_log_shows_its_lines() {
    let asked = run(2, 4, DARK.error, "log");
    let from: Vec<u64> = asked
        .iter()
        .filter_map(|r| match r {
            GreeterRequest::Log { from } => Some(*from),
            _ => None,
        })
        .collect();
    assert_eq!(from[..3], [0, 60, 100]);
}
