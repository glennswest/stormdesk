//! ADR-0006 (#58): the shell connects to the compositor's private socket and completes the
//! handshake, and is refused when the compositor did not launch it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::time::Duration;

use stormdesk_compositor::headless::Headless;
use stormdesk_shell::ipc;

const LIMIT: Duration = Duration::from_secs(20);

fn socket(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sd-shell-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("c.sock")
}

#[test]
fn the_shell_completes_the_handshake() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("ok");
    comp.serve_ipc(&path).unwrap();
    // The compositor launched this process (it stands in for the shell here).
    comp.allow_peer(std::process::id());
    let p = path.clone();
    let shell = std::thread::spawn(move || ipc::connect(&p));
    assert!(comp.run_until(LIMIT, |_| shell.is_finished()).unwrap());
    let link = shell.join().unwrap();
    assert!(link.is_ok(), "{link:?}");
    assert_eq!(comp.shell_links(), 1);
}

#[test]
fn a_shell_the_compositor_did_not_launch_is_refused() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let path = socket("refused");
    comp.serve_ipc(&path).unwrap();
    let p = path.clone();
    let shell = std::thread::spawn(move || ipc::connect(&p));
    assert!(comp.run_until(LIMIT, |_| shell.is_finished()).unwrap());
    assert!(shell.join().unwrap().is_err());
    assert_eq!(comp.shell_links(), 0);
}
