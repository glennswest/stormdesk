//! SESS-002-a: the order things start and stop in, with stand-ins that write it down.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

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
    assert!(at("start settingsd") < at("start compositor"), "{log}");
    assert!(at("start compositor") < at("start notifyd"), "{log}");
    assert!(at("start compositor") < at("start auto"), "{log}");
    assert!(log.contains("start notifyd wl-7 wayland"), "{log}");
    assert!(log.contains("start auto wl-7 wayland"), "{log}");
    assert!(at("stop auto") < at("stop notifyd"), "{log}");
    assert!(at("stop notifyd") < at("stop settingsd"), "{log}");
    fs::remove_dir_all(dir).unwrap();
}

/// Without a bus the services that need one stay away, and the desktop still starts.
#[test]
fn a_session_without_a_bus() {
    let dir = std::env::temp_dir().join(format!("stormdesk-nobus-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let programs = Programs {
        bus: None,
        settingsd: stand_in(&dir, "settingsd", WAIT),
        compositor: stand_in(&dir, "compositor", "echo WAYLAND_DISPLAY=wl-8"),
        shell: "shell".into(),
        notifyd: stand_in(&dir, "notifyd", WAIT),
        backend: "headless".into(),
    };
    Session::new().run(&programs, &dir, None, &[]).unwrap();
    let log = fs::read_to_string(dir.join("log")).unwrap();
    assert_eq!(log.trim(), "start compositor  wayland");
    fs::remove_dir_all(dir).unwrap();
}
