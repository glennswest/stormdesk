//! SESS-002-a: the order things start and stop in, with stand-ins that write it down.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use stormdesk_proto::ipc::After;
use stormdesk_session::{Programs, Session};

/// A program that writes when it starts and ends to `log`, and does `body` between.
fn stand_in(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    let log = dir.join("log");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\necho \"start {name} $WAYLAND_DISPLAY $XDG_SESSION_TYPE\" >> {log}\n\
             trap 'echo \"stop {name}\" >> {log}; exit 0' TERM\n{body}\n",
            log = log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

const WAIT: &str = "while :; do sleep 0.02; done";

#[test]
fn sess_002_a_order() {
    let dir = std::env::temp_dir().join(format!("stormdesk-session-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let programs = Programs {
        bus: None,
        systemctl: None,
        settingsd: stand_in(&dir, "settingsd", WAIT),
        // It ends once everything else is up, as after a logout.
        compositor: stand_in(
            &dir,
            "compositor",
            &format!(
                "sleep 0.2\necho WAYLAND_DISPLAY=wl-7\n\
                 until grep -q 'start auto' {0} && grep -q 'start notifyd' {0}; do sleep 0.02; done",
                dir.join("log").display()
            ),
        ),
        shell: "shell".into(),
        notifyd: stand_in(&dir, "notifyd", WAIT),
        backend: "headless".into(),
    };
    let auto = stand_in(&dir, "auto", WAIT);
    let mut session = Session::new();
    let bus = Some("unix:path=/nowhere".into());
    let autostart = [vec![auto.to_string_lossy().into_owned()]];
    session.run(&programs, &dir, bus, &autostart).unwrap();
    session.stop();

    let log = fs::read_to_string(dir.join("log")).unwrap();
    let at = |what: &str| {
        log.lines()
            .position(|l| l.starts_with(what))
            .unwrap_or_else(|| panic!("no {what} in {log}"))
    };
    // settingsd and the compositor start one right after the other and write down when they first
    // run, which may be the other way round; in which order they are started, SESS-002-b sees.
    assert!(at("start settingsd") < at("start notifyd"), "{log}");
    assert!(at("start compositor") < at("start notifyd"), "{log}");
    assert!(at("start compositor") < at("start auto"), "{log}");
    assert!(log.contains("start notifyd wl-7 wayland"), "{log}");
    assert!(log.contains("start auto wl-7 wayland"), "{log}");
    assert!(at("stop auto") < at("stop notifyd"), "{log}");
    assert!(at("stop notifyd") < at("stop settingsd"), "{log}");
    fs::remove_dir_all(dir).unwrap();
}

/// Without a bus the services that need one stay away, and the desktop still starts. The socket of
/// one that is gone is none (#97).
#[test]
fn a_session_without_a_bus() {
    let dir = std::env::temp_dir().join(format!("stormdesk-nobus-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    drop(std::os::unix::net::UnixListener::bind(dir.join("bus")).unwrap());
    // A program that another test starts just now has it until it runs, as a copy of this process.
    while std::os::unix::net::UnixStream::connect(dir.join("bus")).is_ok() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(dir.join("bus").exists());
    let programs = Programs {
        bus: None,
        systemctl: None,
        settingsd: stand_in(&dir, "settingsd", WAIT),
        // SESS-005: it ends with the code for shutting down.
        compositor: stand_in(&dir, "compositor", "echo WAYLAND_DISPLAY=wl-8\nexit 81"),
        shell: "shell".into(),
        notifyd: stand_in(&dir, "notifyd", WAIT),
        backend: "headless".into(),
    };
    let after = Session::new().run(&programs, &dir, None, &[]).unwrap();
    assert_eq!(after, After::ShutDown);
    let log = fs::read_to_string(dir.join("log")).unwrap();
    assert_eq!(log.trim(), "start compositor  wayland");
    fs::remove_dir_all(dir).unwrap();
}

fn log(dir: &Path) -> String {
    fs::read_to_string(dir.join("log")).unwrap_or_default()
}

/// SESS-002-b: with a user's systemd the services are its units, and the order is the same.
#[test]
fn sess_002_b_units() {
    let dir = std::env::temp_dir().join(format!("stormdesk-units-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let systemctl = dir.join("systemctl");
    fs::write(
        &systemctl,
        format!(
            "#!/bin/sh\necho \"$2 $3 $WAYLAND_DISPLAY\" >> {}\n",
            dir.join("log").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755)).unwrap();
    let programs = Programs {
        bus: None,
        systemctl: Some(systemctl),
        settingsd: stand_in(&dir, "settingsd", WAIT),
        compositor: stand_in(&dir, "compositor", "echo WAYLAND_DISPLAY=wl-9\nsleep 0.5"),
        shell: "shell".into(),
        notifyd: stand_in(&dir, "notifyd", WAIT),
        backend: "headless".into(),
    };
    let mut session = Session::new();
    let bus = Some("unix:path=/nowhere".into());
    session.run(&programs, &dir, bus, &[]).unwrap();
    session.stop();
    let log = log(&dir);
    let steps: Vec<&str> = log
        .lines()
        .filter(|l| !l.starts_with("reset-failed"))
        .map(str::trim_end)
        .collect();
    assert_eq!(
        steps,
        [
            "import-environment XDG_CURRENT_DESKTOP",
            "start stormdesk-settingsd.service",
            "start compositor  wayland",
            "import-environment XDG_CURRENT_DESKTOP wl-9",
            "start stormdesk-session.target",
            "stop stormdesk-session.target",
            "stop stormdesk-settingsd.service",
            "unset-environment XDG_CURRENT_DESKTOP",
        ]
    );
    fs::remove_dir_all(dir).unwrap();
}

/// SESS-002-c: a service that ends is started again, and the session ends when it is told to.
#[test]
fn sess_002_c_supervision() {
    let dir = std::env::temp_dir().join(format!("stormdesk-again-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let programs = Programs {
        bus: None,
        systemctl: None,
        settingsd: stand_in(&dir, "settingsd", WAIT),
        compositor: stand_in(
            &dir,
            "compositor",
            &format!("echo WAYLAND_DISPLAY=wl-6\n{WAIT}"),
        ),
        shell: "shell".into(),
        // It fails the first time only.
        notifyd: stand_in(
            &dir,
            "notifyd",
            &format!(
                "[ -e {0} ] || {{ touch {0}; exit 1; }}\n{WAIT}",
                dir.join("once").display()
            ),
        ),
        backend: "headless".into(),
    };
    let mut session = Session::new();
    let ended = session.ended();
    let watched = dir.clone();
    let asker = std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while log(&watched).matches("start notifyd").count() < 2 {
            assert!(std::time::Instant::now() < end, "{}", log(&watched));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ended.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let bus = Some("unix:path=/nowhere".into());
    session.run(&programs, &dir, bus, &[]).unwrap();
    session.stop();
    asker.join().unwrap();
    let log = log(&dir);
    assert_eq!(log.matches("start settingsd").count(), 1, "{log}");
    assert!(
        log.contains("stop compositor") && log.contains("stop settingsd"),
        "{log}"
    );
    fs::remove_dir_all(dir).unwrap();
}
