//! COMP-017, #75: only a process the compositor allowed (the input method it launched) is offered
//! the input method manager. Text input stays open to every client.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use stormdesk_compositor::headless::Headless;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};

const LIMIT: Duration = Duration::from_secs(20);
const INPUT_METHOD: &str = "zwp_input_method_manager_v2";
const TEXT_INPUT: &str = "zwp_text_input_manager_v3";

struct Probe;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The interfaces a new client of this process is offered.
fn offered(comp: &mut Headless) -> Vec<String> {
    let stream = comp.connect().unwrap();
    let client = std::thread::spawn(move || {
        let conn = Connection::from_socket(stream).unwrap();
        let (globals, _queue) = registry_queue_init::<Probe>(&conn).unwrap();
        globals
            .contents()
            .with_list(|list| list.iter().map(|g| g.interface.clone()).collect::<Vec<_>>())
    });
    let end = Instant::now() + LIMIT;
    while !client.is_finished() {
        assert!(Instant::now() < end, "the client reads the globals");
        comp.dispatch(Duration::from_millis(10)).unwrap();
    }
    client.join().unwrap()
}

#[test]
fn only_an_allowed_process_is_offered_the_input_method_manager() {
    let mut comp = Headless::new((800, 600)).unwrap();
    let globals = offered(&mut comp);
    assert!(
        !globals.iter().any(|g| g == INPUT_METHOD),
        "a process nobody allowed is not offered it: {globals:?}"
    );
    assert!(
        globals.iter().any(|g| g == TEXT_INPUT),
        "text input is offered to every client"
    );

    let me = std::process::id();
    comp.state_mut().allow_input_method(me);
    assert!(
        offered(&mut comp).iter().any(|g| g == INPUT_METHOD),
        "the allowed process is offered it"
    );

    comp.state_mut().forget_input_method(me);
    assert!(
        !offered(&mut comp).iter().any(|g| g == INPUT_METHOD),
        "and not once it is forgotten"
    );
}

#[test]
fn the_launched_input_method_is_the_allowed_process() {
    let mut comp = Headless::new((800, 600)).unwrap();
    comp.launch_input_method("sleep", ["30"], None).unwrap();
    let ok = comp
        .run_until(LIMIT, |s| !s.input_method_pids().is_empty())
        .unwrap();
    assert!(ok, "the launched process may be the input method");
    assert!(
        !comp
            .state()
            .input_method_pids()
            .contains(&std::process::id()),
        "and only it"
    );
}
