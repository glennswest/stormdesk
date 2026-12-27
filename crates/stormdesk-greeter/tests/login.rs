//! The greeter program on the headless compositor, with this test as the login daemon
//! (LOGIN-001, LOGIN-005, LOGIN-010): it fills the screen and has the keyboard, and what is typed
//! arrives.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use stormdesk_compositor::headless::Headless;
use stormdesk_proto::PROTO_VERSION;
use stormdesk_proto::ipc::{read_frame, write_frame};
use stormdesk_proto::login::{GreeterRequest, LOGIN_SOCKET_ENV, LoginReply, Person};
use stormdesk_theme::{DARK, Rgb};

const LIMIT: Duration = Duration::from_secs(20);
const BTN_LEFT: u32 = 0x110;
const KEY_A: u32 = 30;
const KEY_B: u32 = 48;
const KEY_ENTER: u32 = 28;
const KEY_ESC: u32 = 1;
const KEY_DOWN: u32 = 108;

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

/// The greeter on a display of its own, and what it asks this test's daemon.
struct Greeter {
    comp: Headless,
    asked: mpsc::Receiver<GreeterRequest>,
    child: Child,
    daemon: JoinHandle<()>,
    dir: PathBuf,
}

impl Greeter {
    /// Start it for `people`, wait until it fills the screen and give it the keyboard. The daemon
    /// refuses the first password.
    fn start(name: &str, people: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("stormdesk-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("login.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (tx, asked) = mpsc::channel();
        let people: Vec<Person> = people
            .iter()
            .map(|(name, full_name)| Person {
                name: (*name).into(),
                full_name: (*full_name).into(),
            })
            .collect();
        let daemon = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut tries = 0;
            while let Ok(r) = read_frame::<_, GreeterRequest>(&mut s) {
                let reply = match &r {
                    GreeterRequest::Hello { .. } => LoginReply::Welcome {
                        proto_version: PROTO_VERSION,
                        host: "storm-one".into(),
                        people: people.clone(),
                    },
                    GreeterRequest::Login { .. } => {
                        tries += 1;
                        if tries == 1 {
                            LoginReply::Refused { wait_seconds: 0 }
                        } else {
                            LoginReply::Accepted
                        }
                    }
                    _ => LoginReply::Ending,
                };
                write_frame(&mut s, &reply).unwrap();
                if tx.send(r).is_err() {
                    return;
                }
            }
        });

        let mut comp = Headless::new((1280, 800)).unwrap();
        let stream = OwnedFd::from(comp.connect().unwrap());
        let child = Command::new(env!("CARGO_BIN_EXE_stormdesk-greeter"))
            .env("WAYLAND_SOCKET", "0")
            .env(LOGIN_SOCKET_ENV, &socket)
            .env_remove("STORMDESK_COMPOSITOR_SOCKET")
            .stdin(Stdio::from(stream))
            .spawn()
            .unwrap();
        let mut greeter = Self {
            comp,
            asked,
            child,
            daemon,
            dir,
        };
        assert!(matches!(greeter.request(), GreeterRequest::Hello { .. }));
        let full = greeter
            .comp
            .run_until(LIMIT, |s| {
                s.windows().iter().any(|w| {
                    (w.geometry.x, w.geometry.y, w.geometry.w, w.geometry.h) == (0, 0, 1280, 800)
                })
            })
            .unwrap();
        assert!(
            full,
            "it fills the screen: {:?}",
            greeter.comp.state().windows()
        );
        greeter.settle();
        // This test launched it, not the compositor, so it has no token: click for the keyboard, on
        // the empty top corner. What has the focus in it keeps it.
        greeter.click((20.0, 20.0));
        let state = greeter.comp.run_until(LIMIT, |s| s.focused().is_some());
        assert!(state.unwrap());
        greeter.settle();
        greeter
    }

    fn request(&mut self) -> GreeterRequest {
        wait(&mut self.comp, &self.asked)
    }

    fn settle(&mut self) {
        self.comp
            .run_until(Duration::from_millis(500), |_| false)
            .unwrap();
    }

    fn click(&mut self, at: (f64, f64)) {
        self.comp.state_mut().pointer_motion(at, 1);
        self.comp.state_mut().pointer_button(BTN_LEFT, true, 2);
        self.comp.state_mut().pointer_button(BTN_LEFT, false, 3);
        self.settle();
    }

    fn key(&mut self, key: u32) {
        self.comp.state_mut().key(key, true, 1);
        self.comp.state_mut().key(key, false, 2);
        self.settle();
    }

    fn finish(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.daemon.join().unwrap();
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

fn ab(name: &str) -> GreeterRequest {
    GreeterRequest::Login {
        name: name.into(),
        password: "ab".into(),
    }
}

/// LOGIN-001-b: one account is chosen already, and only the password is asked for. Nothing is
/// along the top.
#[test]
fn a_login() {
    let mut greeter = Greeter::start("greeter", &[("ann", "Ann Lee")]);
    shot(&greeter.comp, "greeter.ppm");
    let picture = greeter.comp.state().screenshot();
    let argb = |Rgb(r, g, b): Rgb| Some(u32::from_be_bytes([0xff, r, g, b]));
    for c in [DARK.accent, DARK.surface[1]] {
        assert!((0..1280).all(|x| (0..40).all(|y| picture.argb(x, y) != argb(c))));
    }
    assert_eq!(picture.argb(470, 400), argb(DARK.surface[1]), "the card");

    type_password(&mut greeter.comp);
    assert!(greeter.request() == ab("ann"), "the first try");
    greeter.settle();
    shot(&greeter.comp, "greeter-refused.ppm");
    // The field is empty again and has the focus.
    type_password(&mut greeter.comp);
    assert!(greeter.request() == ab("ann"), "the second try");
    greeter.finish();
}

/// LOGIN-001-c: of several people one is chosen with the arrow keys.
#[test]
fn several_people() {
    let mut greeter = Greeter::start("people", &[("ann", "Ann Lee"), ("bob", "")]);
    shot(&greeter.comp, "greeter-people.ppm");
    greeter.key(KEY_DOWN);
    greeter.key(KEY_ENTER);
    type_password(&mut greeter.comp);
    assert!(greeter.request() == ab("bob"), "the second of them");
    greeter.finish();
}

/// LOGIN-010-a: the power button asks once more; Esc is no, Enter shuts down.
#[test]
fn shutting_down() {
    let mut greeter = Greeter::start("power", &[("ann", "Ann Lee")]);
    // The last thing in the bar along the foot.
    let power = (1240.0, 780.0);
    greeter.click(power);
    shot(&greeter.comp, "greeter-power.ppm");
    greeter.key(KEY_ESC);
    assert!(greeter.asked.try_recv().is_err(), "Esc asked for something");
    greeter.click(power);
    greeter.key(KEY_ENTER);
    assert!(greeter.request() == GreeterRequest::ShutDown);
    greeter.finish();
}
