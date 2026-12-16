//! ADR-0006 (#58): the private shell↔compositor socket — handshake, peer check, and the shell the
//! compositor launches (COMP-009) being the one process let in.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use stormdesk_compositor::headless::Headless;
use stormdesk_proto::ipc::{CompositorToShell, ShellToCompositor, read_frame, write_frame};
use stormdesk_proto::{COMPOSITOR_SOCKET_ENV, PROTO_VERSION};

const LIMIT: Duration = Duration::from_secs(20);

/// A socket path of its own for each test, short enough for `sun_path`.
fn socket(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("c.sock")
}

/// Dispatch until `done` holds or the limit passes.
fn pump(comp: &mut Headless, mut done: impl FnMut(&Headless) -> bool) -> bool {
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if done(comp) {
            return true;
        }
        comp.dispatch(Duration::from_millis(20)).unwrap();
    }
    done(comp)
}

/// Connect, send `first`, and collect every frame the compositor sends until it closes or goes
/// quiet.
fn client(path: PathBuf, first: ShellToCompositor) -> JoinHandle<Vec<CompositorToShell>> {
    std::thread::spawn(move || {
        let mut s = UnixStream::connect(&path).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // A refused peer may see its write fail: the compositor has already closed.
        let _ = write_frame(&mut s, &first);
        let mut got = Vec::new();
        while let Ok(m) = read_frame::<_, CompositorToShell>(&mut s) {
            got.push(m);
            if got.len() > 4 {
                break;
            }
        }
        got
    })
}

fn welcome() -> CompositorToShell {
    CompositorToShell::Welcome {
        proto_version: PROTO_VERSION,
    }
}

#[test]
fn a_launched_peer_gets_welcome_and_stays() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("hello");
    comp.serve_ipc(&path).unwrap();
    comp.allow_peer(std::process::id());

    let p = path.clone();
    let conn = std::thread::spawn(move || {
        let mut s = UnixStream::connect(&p).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write_frame(
            &mut s,
            &ShellToCompositor::Hello {
                proto_version: PROTO_VERSION,
            },
        )
        .unwrap();
        let w: CompositorToShell = read_frame(&mut s).unwrap();
        (w, s)
    });
    assert!(pump(&mut comp, |_| conn.is_finished()));
    let (w, stream) = conn.join().unwrap();
    assert_eq!(w, welcome());
    assert_eq!(comp.shell_links(), 1);
    drop(stream);
    assert!(pump(&mut comp, |c| c.shell_links() == 0));
}

#[test]
fn a_process_the_compositor_did_not_launch_is_refused() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("refused");
    comp.serve_ipc(&path).unwrap();
    let c = client(
        path,
        ShellToCompositor::Hello {
            proto_version: PROTO_VERSION,
        },
    );
    assert!(pump(&mut comp, |_| c.is_finished()));
    assert!(c.join().unwrap().is_empty());
    assert_eq!(comp.shell_links(), 0);
}

#[test]
fn a_different_protocol_version_is_answered_then_closed() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("version");
    comp.serve_ipc(&path).unwrap();
    comp.allow_peer(std::process::id());
    let c = client(
        path,
        ShellToCompositor::Hello {
            proto_version: PROTO_VERSION + 1,
        },
    );
    assert!(pump(&mut comp, |_| c.is_finished()));
    assert_eq!(c.join().unwrap(), [welcome()]);
    assert_eq!(comp.shell_links(), 0);
}

#[test]
fn the_first_message_must_be_hello() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("nohello");
    comp.serve_ipc(&path).unwrap();
    comp.allow_peer(std::process::id());
    let c = client(path, ShellToCompositor::SwitcherCancel);
    assert!(pump(&mut comp, |_| c.is_finished()));
    assert!(c.join().unwrap().is_empty());
    assert_eq!(comp.shell_links(), 0);
}

#[test]
fn a_live_socket_is_not_taken_over_and_a_stale_one_is() {
    let path = socket("busy");
    let mut first = Headless::new((800, 600)).unwrap();
    first.serve_ipc(&path).unwrap();
    let mut second = Headless::new((800, 600)).unwrap();
    assert!(second.serve_ipc(&path).is_err());
    drop(first);
    assert!(!path.exists(), "the socket is removed with its compositor");

    // Left behind by a compositor that is gone: nothing answers on it.
    std::fs::write(&path, "").unwrap();
    second.serve_ipc(&path).unwrap();
    assert!(UnixStream::connect(&path).is_ok());
}

/// Run as the shell by `the_launched_shell_is_let_in`: say Hello on the socket the compositor
/// names in the environment, then hold the connection until the compositor goes away.
#[test]
#[ignore = "helper: the shell process of the_launched_shell_is_let_in"]
fn shell_helper() {
    let Some(path) = std::env::var_os(COMPOSITOR_SOCKET_ENV) else {
        return;
    };
    let mut s = UnixStream::connect(path).unwrap();
    write_frame(
        &mut s,
        &ShellToCompositor::Hello {
            proto_version: PROTO_VERSION,
        },
    )
    .unwrap();
    let w: CompositorToShell = read_frame(&mut s).unwrap();
    assert_eq!(w, welcome());
    let mut rest = Vec::new();
    let _ = s.read_to_end(&mut rest);
}

/// COMP-009 and ADR-0006: the compositor starts the shell with the socket's path and its Wayland
/// display in the environment, and lets that process in.
#[test]
fn the_launched_shell_is_let_in() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("launch");
    comp.serve_ipc(&path).unwrap();
    let me = std::env::current_exe().unwrap();
    comp.launch_shell(
        me,
        ["shell_helper", "--exact", "--ignored", "--test-threads=1"],
        Some(std::ffi::OsStr::new("wayland-test")),
    )
    .unwrap();
    assert!(
        pump(&mut comp, |c| c.shell_links() == 1),
        "the launched shell did not complete the handshake"
    );
}

/// The environment the shell is started with.
#[test]
fn the_shell_gets_wayland_display_and_the_socket_path() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("env");
    comp.serve_ipc(&path).unwrap();
    let out = path.with_file_name("env.txt");
    let script = format!(
        "printf '%s\\n%s\\n' \"$WAYLAND_DISPLAY\" \"${COMPOSITOR_SOCKET_ENV}\" > {}.tmp && mv {0}.tmp {0}; exec sleep 30",
        out.display()
    );
    comp.launch_shell(
        "sh",
        ["-c", script.as_str()],
        Some(std::ffi::OsStr::new("wayland-test")),
    )
    .unwrap();
    assert!(pump(&mut comp, |_| out.exists()));
    let env = std::fs::read_to_string(&out).unwrap();
    assert_eq!(env, format!("wayland-test\n{}\n", path.display()));
}
