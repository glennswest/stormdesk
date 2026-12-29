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

/// Say it is ready once `$TEXT` is on the screen, with the cursor after it.
const TYPED: &str = r#"printf '%s' "$TEXT"; printf '\033]0;typed\007'; read -r last"#;

/// The terminal's foreground, in which the cursor is drawn.
const FOREGROUND: [u8; 3] = [0xd8, 0xdc, 0xe2];

/// TERM-011-a: with `count` characters typed on an output of this `scale`, the cursor is right after the
/// last. `fonts` is the font configuration, where it is not the system's.
fn the_cursor_is_after(count: usize, scale: f64, fonts: Option<&str>) {
    let what = format!("{count} characters at {scale}, fonts {fonts:?}");
    let mut comp = Headless::new((1800, 1200)).unwrap();
    comp.state_mut().set_output_scale(scale);
    let stream = OwnedFd::from(comp.connect().unwrap());
    let mut command = Command::new(env!("CARGO_BIN_EXE_stormdesk-terminal"));
    if let Some(file) = fonts {
        command.env("FONTCONFIG_FILE", file);
    }
    let mut child = command
        .args(["-e", "/bin/sh", "-c", TYPED])
        .env("WAYLAND_SOCKET", "0")
        // Narrow ones, which a font that is not monospace would draw far to the left, and a wide one.
        .env("TEXT", "i".repeat(count - 1) + "M")
        .stdin(Stdio::from(stream))
        .spawn()
        .unwrap();
    // It holds a copy of the connection, which would keep the window when the program has ended.
    drop(command);
    wait_title(&mut comp, "typed");
    // Without the title bar, which is on top of what the terminal draws.
    let w = terminal(&comp).unwrap();
    let (mut g, drawn) = (w.geometry, w.surface_size.unwrap().1);
    g.y += g.h - drawn;
    g.h = drawn;
    let centre = (f64::from(g.x + g.w / 2), f64::from(g.y + g.h / 2));
    comp.state_mut().pointer_motion(centre, 1);
    comp.state_mut().pointer_button(BTN_LEFT, true, 2);
    comp.state_mut().pointer_button(BTN_LEFT, false, 3);
    assert!(comp.run_until(LIMIT, |s| s.focused().is_some()).unwrap());
    comp.run_until(Duration::from_millis(500), |_| false)
        .unwrap();

    let shot = comp.state().screenshot();
    let at = |x: i32, y: i32| {
        let i = usize::try_from((y * shot.width + x) * 4).unwrap();
        [shot.bytes[i + 2], shot.bytes[i + 1], shot.bytes[i]]
    };
    // The cursor is a block: no character has a line as long in the text's colour.
    let block = |x: i32| {
        let mut top = g.y;
        for y in g.y..g.y + g.h {
            if at(x, y) != FOREGROUND {
                if y - top >= 13 {
                    return Some((top, y));
                }
                top = y + 1;
            }
        }
        None
    };
    let columns: Vec<(i32, (i32, i32))> = (g.x..g.x + g.w)
        .filter_map(|x| Some((x, block(x)?)))
        .collect();
    let (&(left, (top, bottom)), &(right, _)) = (
        columns.first().expect("a cursor"),
        columns.last().expect("a cursor"),
    );
    let width = right - left + 1;
    assert!((5..=13).contains(&width), "{what}: {width} wide");
    assert_eq!(
        columns.len(),
        usize::try_from(width).unwrap(),
        "{what}: one block"
    );
    // On the row where the text ends, of 80 columns.
    let row = i32::try_from((count - 1) / 80).unwrap();
    assert_eq!((top - g.y) / (bottom - top), row, "{what}");
    let bright = |x: &i32| (top..bottom).any(|y| at(*x, y).iter().all(|c| *c > 0x60));
    let first = (g.x..left).find(bright).expect("text before the cursor");
    let last = (g.x..left).rfind(bright).expect("text before the cursor");
    assert!(
        left - last - 1 <= width / 2,
        "{what}: the cursor is at {left}, the text ends at {last}"
    );
    let cells = f64::from(left - first) * 80.0 / f64::from(g.w);
    let typed = f64::from(i32::try_from((count - 1) % 80 + 1).unwrap());
    assert!(
        (cells - typed).abs() < 2.0,
        "{what}: {cells} cells of text, {typed} typed"
    );

    tap(&mut comp, KEY_ENTER);
    assert!(
        comp.run_until(LIMIT, |s| s.windows().is_empty()).unwrap(),
        "{what}: the window goes with the shell"
    );
    assert!(child.wait().unwrap().success());
}

/// TERM-011-a, along a line and after it wrapped.
#[test]
fn term_011_a_the_cursor_is_where_the_text_goes() {
    for scale in [1.0, 1.5, 2.0] {
        for count in [70, 100] {
            the_cursor_is_after(count, scale, None);
        }
    }
}

/// TERM-011-a on a system without a font configuration, where nothing says which font is monospace (#124).
#[test]
fn term_011_a_without_a_font_configuration() {
    the_cursor_is_after(70, 1.0, Some("/nonexistent/fonts.conf"));
}
