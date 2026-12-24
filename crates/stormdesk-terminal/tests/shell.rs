//! The terminal program with a real shell in it, on the headless compositor (TERM-001, TERM-004,
//! TERM-006, TERM-008): what is typed reaches the shell, the shell's title is the window's, a new
//! size reaches the shell, and the window goes when the shell ends.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use stormdesk_compositor::headless::Headless;
use stormdesk_compositor::state::WindowInfo;

const LIMIT: Duration = Duration::from_secs(20);
const APP_ID: &str = "stormdesk-terminal";
const BTN_LEFT: u32 = 0x110;
const KEY_A: u32 = 30;
const KEY_B: u32 = 48;
const KEY_ENTER: u32 = 28;
const KEY_UP: u32 = 103;
const KEY_LEFTMETA: u32 = 125;

/// What the shell does: say it is ready in its title, then answer each step in files.
const SCRIPT: &str = r#"
printf '\033]0;ready\007'
stty size > "$OUT/size"
read -r line; printf '%s' "$line" > "$OUT/line"
printf '\033]0;resize\007'
trap 'stty size > "$OUT/size2"; printf "\033]0;resized\007"' WINCH
while [ ! -e "$OUT/size2" ]; do sleep 0.05; done
printf '\033[31mred\033[m on the screen\r\n'
read -r last
"#;

fn terminal(comp: &Headless) -> Option<WindowInfo> {
    comp.state()
        .windows()
        .into_iter()
        .find(|w| w.app_id.as_deref() == Some(APP_ID))
}

fn wait_title(comp: &mut Headless, title: &str) {
    let ok = comp
        .run_until(LIMIT, |s| {
            s.windows()
                .iter()
                .any(|w| w.title.as_deref() == Some(title))
        })
        .unwrap();
    assert!(
        ok,
        "the title becomes {title}: {:?}",
        comp.state().windows()
    );
}

fn tap(comp: &mut Headless, key: u32) {
    comp.state_mut().key(key, true, 1);
    comp.state_mut().key(key, false, 2);
    comp.dispatch(Duration::from_millis(20)).unwrap();
}

fn rows_cols(path: &Path) -> (u32, u32) {
    let text = std::fs::read_to_string(path).unwrap();
    let mut n = text.split_whitespace().map(|n| n.parse().unwrap());
    (n.next().unwrap(), n.next().unwrap())
}

#[test]
fn a_shell_in_a_window() {
    let out = std::env::temp_dir().join(format!("stormdesk-terminal-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    let mut comp = Headless::new((1280, 800)).unwrap();
    // The connection is handed over as the program's standard input.
    let stream = OwnedFd::from(comp.connect().unwrap());
    let mut child = Command::new(env!("CARGO_BIN_EXE_stormdesk-terminal"))
        .args(["-e", "/bin/sh", "-c", SCRIPT])
        .env("WAYLAND_SOCKET", "0")
        .env("OUT", &out)
        .stdin(Stdio::from(stream))
        .spawn()
        .unwrap();
    wait_title(&mut comp, "ready");

    let w = terminal(&comp).unwrap();
    let centre = (
        f64::from(w.geometry.x + w.geometry.w / 2),
        f64::from(w.geometry.y + w.geometry.h / 2),
    );
    comp.state_mut().pointer_motion(centre, 1);
    comp.state_mut().pointer_button(BTN_LEFT, true, 2);
    comp.state_mut().pointer_button(BTN_LEFT, false, 3);
    assert!(comp.run_until(LIMIT, |s| s.focused().is_some()).unwrap());
    comp.run_until(Duration::from_millis(300), |_| false)
        .unwrap();
    for key in [KEY_A, KEY_B, KEY_ENTER] {
        tap(&mut comp, key);
    }
    wait_title(&mut comp, "resize");
    assert_eq!(std::fs::read_to_string(out.join("line")).unwrap(), "ab");
    let (rows, cols) = rows_cols(&out.join("size"));
    assert_eq!((rows, cols), (24, 80), "an 80x24 window");

    // Super+Up maximizes the focused window (COMP-006).
    comp.state_mut().key(KEY_LEFTMETA, true, 10);
    tap(&mut comp, KEY_UP);
    comp.state_mut().key(KEY_LEFTMETA, false, 13);
    wait_title(&mut comp, "resized");
    let (rows2, cols2) = rows_cols(&out.join("size2"));
    assert!(rows2 > rows && cols2 > cols, "{rows2}x{cols2}");

    // Something is drawn: the text's red is on the window.
    comp.run_until(Duration::from_millis(500), |_| false)
        .unwrap();
    let shot = comp.state().screenshot();
    let reddish = shot
        .bytes
        .chunks(4)
        .filter(|p| matches!(p, [b, g, r, _] if *r > 180 && *g < 130 && *b < 130))
        .count();
    assert!(reddish > 20, "red text is on the screen: {reddish} pixels");
    if let Some(dir) = std::env::var_os("STORMDESK_SHOTS") {
        let mut ppm = format!("P6\n{} {}\n255\n", shot.width, shot.height).into_bytes();
        for p in shot.bytes.chunks(4) {
            if let [b, g, r, _] = p {
                ppm.extend([*r, *g, *b]);
            }
        }
        std::fs::write(Path::new(&dir).join("terminal.ppm"), ppm).unwrap();
    }

    tap(&mut comp, KEY_ENTER);
    assert!(
        comp.run_until(LIMIT, |s| s.windows().is_empty()).unwrap(),
        "the window goes with the shell"
    );
    assert!(child.wait().unwrap().success());
    std::fs::remove_dir_all(&out).unwrap();
}
