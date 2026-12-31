//! LOGIN-009-a: from the greeter into a session and back, as a machine with `stormdesk-login`
//! does it, without a login service or a message bus. The account is the guest's only.

use super::*;
use std::cell::Cell;

/// The guest's own account, whose password is "storm".
const UID: u32 = 2000;
const HASH: &str = "$6$stormdesktest$GkeTNCTvYkrWIOFE6pAJ3CIm0cGwgJjsxIopXzbuM0VyRyYfCqE1h4a2obco4KKBx81PYgbenPO6.kMFoyLm/.";
const PASSWORD: &str = "storm";

type Check = fn(&mut Vm) -> Result<()>;

const fn on(name: &'static str, displays: &'static [&'static str]) -> Machine<'static> {
    Machine {
        name,
        displays,
        firmware: false,
        small: false,
    }
}

const VIRTIO: &[&str] = &["virtio-gpu-pci"];

/// What a server without a known monitor shows, and not the size the greeter's windows start with.
const SMALL: &[&str] = &["virtio-gpu-pci,xres=1024,yres=768"];

/// What most monitors show.
const LARGE: &[&str] = &["virtio-gpu-pci,xres=1920,yres=1080"];

/// A small tablet's, with [`small_monitor`].
const DENSE: &[&str] = &["virtio-gpu-pci,xres=1800,yres=1200"];

/// Each in a guest of its own, with the target it boots to.
pub(super) const CHECKS: [(Machine, &str, Check); 10] = [
    (on("login", VIRTIO), "drm-test-login", check),
    (on("login-small", SMALL), "drm-test-login", check),
    (on("login-large", LARGE), "drm-test-login", check),
    (
        Machine {
            small: true,
            ..on("login-dense", DENSE)
        },
        "drm-test-login",
        check_dense,
    ),
    (on("tabs", VIRTIO), "drm-test-tabs", check_tabs),
    (on("good-boot", SMALL), "drm-test-tabs", check_good_boot),
    (on("automatic", SMALL), "drm-test-auto", check_automatic),
    (on("early", VIRTIO), "drm-test-early", check_early),
    (
        on("early-two", &["virtio-gpu-pci", "bochs-display"]),
        "drm-test-early",
        check_early_two,
    ),
    (
        Machine {
            firmware: true,
            ..on("early-firmware", &["VGA"])
        },
        "drm-test-early",
        check_early_firmware,
    ),
];

const PROGRAMS: [&str; 10] = [
    // The session starts its own message bus (SESS-002).
    "stormdesk-bus",
    "stormdesk-compositor",
    "stormdesk-greeter",
    "stormdesk-login",
    "stormdesk-notifyd",
    "stormdesk-session",
    "stormdesk-settings",
    "stormdesk-settingsd",
    "stormdesk-shell",
    "stormdesk-terminal",
];

/// How long the guest may take to shut down.
const ENDS: Duration = Duration::from_secs(120);

/// The terminal's background.
const TERMINAL: [u8; 3] = [0x16, 0x1a, 0x20];

/// The programs and files are where the packages put them. The programs' directories here may be
/// closed to other users, so they are mounted elsewhere.
pub(super) const LOGIN: &str = "set -e
export NO_COLOR=1 RUST_LOG=info
mkdir -p /run/programs /home/ann
ls -l '@DIR@/programs'
mount --bind '@DIR@/programs' /run/programs
ln -sf /run/programs/* /usr/bin/
cp -r '@ICONS@/stormdesk' /usr/share/icons/
cp '@ICONS@'/../../data/applications/*.desktop /usr/share/applications/
chmod -R a+rX /usr/share/icons/stormdesk /usr/share/applications
# Without this machine's people, and with one of the guest's own.
awk -F: '$3 < 1000 || $3 > 59999' /etc/passwd > /etc/passwd.new
echo 'ann:x:2000:2000:Ann Lee:/home/ann:/bin/bash' >> /etc/passwd.new
mv -f /etc/passwd.new /etc/passwd
(umask 077; echo 'ann:@HASH@:20000::::::' > /etc/shadow.new)
mv -f /etc/shadow.new /etc/shadow
chown 2000:2000 /home/ann
# In place of a firewall, one that only says how it is (SET-016).
cat > /usr/bin/firewall-cmd <<'FIREWALL'
#!/bin/bash
case \"$*\" in
  --state) echo running;;
  --get-default-zone) echo public;;
  --get-active-zones) printf 'home\\n  interfaces: wlan0\\n';;
  --query-panic) echo no; exit 1;;
  *--list-all) printf 'home (active)\\n  target: default\\n  interfaces: wlan0\\n  services: ssh mdns\\n  ports: 8080/tcp\\n';;
  *) exit 2;;
esac
FIREWALL
chmod 755 /usr/bin/firewall-cmd
# As init does, before anything else.
echo '{\"stage\":\"Network\",\"state\":\"working\"}' > /run/boot-status
if grep -q drm-test-early /proc/cmdline; then
  # The early boot screen still shows what init reports, on the new root directory.
  echo '{\"stage\":\"Network\",\"state\":\"failed\",\"reason\":\"no DHCP answer on eth0\"}' > /run/boot-status
  until [ -e /run/go-on ]; do sleep 0.2; done
fi
if grep -q drm-test-auto /proc/cmdline; then
  # No password opens this account (LOGIN-013-a). In place of the system's program, one that only says what
  # it is asked.
  sed -i 's/^ann:[^:]*:/ann:*:/' /etc/shadow
  cat > /usr/libexec/pam-session <<'PAM'
#!/bin/bash
if [ \"$1\" = --check ]; then
  read -r password
  echo \"pam-session: check $2 $3 $4\"
  [ \"$2 $3 $password\" = 'stormdesk ann old' ] && exit 78
  [ \"$2 $3 $password\" = 'stormdesk ann storm' ] || exit 77
  exit 0
fi
echo \"pam-session: open $1 $2 $3\"
[ \"$1\" = --authenticated ] && shift && [ \"$1 $2\" = 'stormdesk ann' ] || [ \"$1 $2\" = 'stormdesk-autologin ann' ] || exit 77
shift 3
\"$@\"
code=$?
echo \"pam-session: closed, $code\"
exit $code
PAM
  chmod 755 /usr/libexec/pam-session
  /run/programs/stormdesk-login --automatic root && echo 'root is taken'
  /run/programs/stormdesk-login --automatic ann
fi
exec /run/programs/stormdesk-login \"$@\"
";

/// Copy the programs in `bin` to `to`, for every user to run, as packages install them: the build
/// directory's own may be for its user only.
pub(super) fn install(bin: &Path, to: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let open = || std::fs::Permissions::from_mode(0o755);
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to)?;
    std::fs::set_permissions(to, open())?;
    for name in PROGRAMS {
        let program = to.join(name);
        std::fs::copy(bin.join(name), &program).with_context(|| format!("copying {name}"))?;
        std::fs::set_permissions(&program, open())?;
    }
    Ok(())
}

pub(super) fn script() -> String {
    LOGIN.replace("@HASH@", HASH)
}

/// Whether the login shows: its card, inside the left edge, where nothing is written, and none of the
/// boot screen's tabs (LOGIN-001).
fn greeter(s: &Screen) -> bool {
    let tabs = (0..6).any(|tab| is(s, 96 * tab + 8, 38, DARK.accent));
    is(s, s.width / 2 - 170, s.height / 2, DARK.surface[1]) && !tabs
}

/// THEME-010-c: whether the operating system's logo is in the greeter's bar, or in the middle of a boot
/// screen.
fn logo(s: &Screen, colour: [u8; 3], bar: bool) -> bool {
    let (mut rows, columns) = if bar {
        (s.height - 40..s.height, 0..60)
    } else {
        (60..s.height, s.width / 4..s.width * 3 / 4)
    };
    rows.any(|y| columns.clone().any(|x| s.at(x, y) == colour))
}

fn check(vm: &mut Vm) -> Result<()> {
    let first = vm.wait_for("the greeter", BOOT, greeter)?;
    let (w, h) = (first.width, first.height);
    ensure!(logo(&first, vm.logo, true), "the greeter has no logo");
    picture(vm, "greeter")?;

    // The only account is chosen, so its password can be typed at once (LOGIN-001).
    let refusal = |s: &Screen| {
        (h / 3..h * 9 / 10).any(|y| (w / 2 - 170..w / 2 + 170).any(|x| is(s, x, y, DARK.error)))
    };
    ensure!(!refusal(&first), "the greeter begins with an error");
    vm.type_line("wrong")?;
    vm.wait_for("the refusal", STEP, refusal)?;
    vm.wait_for_log("a login was refused", 1)?;
    picture(vm, "refused")?;

    log_in(vm, 1)?;
    vm.keys(&["meta_l"])?;
    vm.wait_for("the menu", STEP, |s| is(s, 600, h - 450, LIGHT.accent))?;
    picture(vm, "menu")?;
    // Terminal is the first favourite.
    vm.point(80, h - 496, (w, h))?;
    vm.click()?;
    vm.wait_for("the terminal", STEP, |s| {
        s.at(w / 2, h / 2 + 100) == TERMINAL
    })?;
    std::thread::sleep(Duration::from_secs(1));
    vm.type_line("uname -a | tee out")?;
    // The shell may take a moment to write it.
    std::thread::sleep(Duration::from_secs(2));
    vm.tell("read-out")?;
    vm.wait_for_log(&format!("written by {UID}: Linux "), 1)?;
    picture(vm, "terminal")?;
    vm.type_line("exit")?;
    vm.wait_for("the terminal closed", STEP, |s| s.bare(w / 2, h / 2 + 100))?;

    // The settings work, over the bus that the session starts itself (SESS-002).
    dark_and_light(vm, (w, h), |s| s.bare(w / 2, h / 2))?;

    log_out(vm, (w, h), ROW_ABOVE)?;
    vm.wait_for_log("the session ended", 1)?;
    vm.wait_for("the greeter again", STEP, greeter)?;
    vm.tell("runtime")?;
    vm.wait_for_log("runtime directory: gone", 1)?;
    // LOGIN-008-a: the runtime directory of another session of the user outlives this one.
    vm.tell("elsewhere")?;
    vm.wait_for_log("another session: there", 1)?;
    std::thread::sleep(Duration::from_secs(1));
    log_in(vm, 2)?;
    vm.tell("kept")?;
    vm.wait_for_log("runtime directory: other", 1)?;
    // COMP-022-c: the last logout left the tablet where this one points. The kernel tells no move
    // that changes nothing, so the click counts only if the compositor asked where it is.
    log_out(vm, (w, h), ROW_ABOVE)?;
    vm.wait_for_log("the session ended", 2)?;
    vm.wait_for("the greeter once more", STEP, greeter)?;
    vm.tell("kept")?;
    vm.wait_for_log("runtime directory: other", 2)?;
    println!("    greeter, refusal, login, terminal, settings, logout and login again: seen");

    // SESS-005-b: Shut down in the menu asks once more, and then the machine ends.
    std::thread::sleep(Duration::from_secs(1));
    log_in(vm, 3)?;
    vm.keys(&["meta_l"])?;
    vm.wait_for("the menu to shut down from", STEP, |s| !s.bare(150, h - 60))?;
    vm.point(80, h - LAST_ROW, (w, h))?;
    vm.click()?;
    vm.wait_for("the question", STEP, |s| {
        is(s, w / 2 - 170, h / 2, LIGHT.surface[1]) && !is(s, 90, h - 200, LIGHT.surface[2])
    })?;
    picture(vm, "shut-down")?;
    vm.keys(&["ret"])?;
    let end = Instant::now() + ENDS;
    while vm.qemu.try_wait()?.is_none() {
        ensure!(Instant::now() < end, "the machine did not shut down");
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("    the machine shut down from the menu: seen");
    Ok(())
}

/// COMP-025-b: on a small screen with many pixels all is drawn twice as large, by itself: the login, the
/// panel, the menu, the pointer, and the terminal, whose cursor is where the text goes (TERM-011).
fn check_dense(vm: &mut Vm) -> Result<()> {
    let first = vm.wait_for("the greeter, twice as large", BOOT, |s| {
        // The card is 360 wide, so 720 here.
        let edge = |x: usize| is(s, x, s.height / 2, DARK.surface[1]);
        // The firmware's picture, before, is smaller than that.
        (s.width, s.height) == (1800, 1200) && edge(s.width / 2 - 340) && edge(s.width / 2 + 340)
    })?;
    let (w, h) = (first.width, first.height);
    ensure!(logo(&first, vm.logo, true), "the greeter has no logo");
    picture(vm, "greeter")?;
    vm.type_line(PASSWORD)?;
    vm.wait_for_log("logged in", 1)?;
    let Rgb(r, g, b) = LIGHT.surface[1];
    vm.wait_for("the desktop with a panel of 80 pixels", STEP, |s| {
        s.at(w / 2, h - 72) == [r, g, b] && s.bare(w / 2, h - 90) && s.bare(200, 200)
    })?;
    std::thread::sleep(Duration::from_secs(1));

    // The pointer is 32 large, so 64 here: black, with a white edge.
    vm.point(300, 300, (w, h))?;
    let count = |s: &Screen, colour: [u8; 3]| {
        let pixels = (290..370).flat_map(|y| (290..370).map(move |x| (x, y)));
        pixels.filter(|(x, y)| s.at(*x, *y) == colour).count()
    };
    vm.wait_for("the pointer, twice as large", STEP, |s| {
        count(s, [0; 3]) > 300 && count(s, [0xff; 3]) > 100
    })?;

    vm.keys(&["meta_l"])?;
    vm.wait_for("the menu", STEP, |s| {
        is(s, 1200, h - 900, LIGHT.accent) && s.bare(w - 100, h - 200)
    })?;
    picture(vm, "menu")?;
    // Terminal is the first favourite.
    vm.point(160, h - 2 * 496, (w, h))?;
    vm.click()?;
    vm.wait_for("the terminal", STEP, |s| {
        s.at(w / 2, h / 2 + 200) == TERMINAL
    })?;
    std::thread::sleep(Duration::from_secs(1));
    // Longer than a line, so that it wraps.
    vm.type_line(&format!("echo {}", "il".repeat(50)))?;
    vm.type_line("uname -a | tee out")?;
    std::thread::sleep(Duration::from_secs(2));
    vm.tell("read-out")?;
    vm.wait_for_log(&format!("written by {UID}: Linux "), 1)?;
    vm.type_text("ls -l | tee out")?;
    picture(vm, "terminal")?;
    vm.keys(&["ret"])?;
    std::thread::sleep(Duration::from_secs(1));
    // SET-012-b: the settings as a command, in the session.
    vm.type_line("stormdesk-settings set appearance.high-contrast true")?;
    vm.type_line("stormdesk-settings set mouse.find-with-ctrl true")?;
    vm.type_line("stormdesk-settings get appearance.high-contrast | tee out")?;
    std::thread::sleep(Duration::from_secs(3));
    vm.tell("read-out")?;
    vm.wait_for_log(&format!("written by {UID}: true"), 1)?;
    // THEME-007-a: the panel's lines are in the accent of high contrast.
    let line = |s: &Screen, Rgb(r, g, b): Rgb| {
        (h - 20..h).any(|y| (100..500).filter(|x| s.at(*x, y) == [r, g, b]).count() > 100)
    };
    vm.wait_for("high contrast", STEP, |s| line(s, HIGH_LIGHT.accent))?;
    picture(vm, "contrast")?;
    // COMP-028-a: the ring is there for a second, so it is asked for again where that was missed.
    let ring = |s: &Screen| is(s, 160 + 120, h - 2 * 496, LIGHT.accent);
    let mut seen = false;
    for _ in 0..5 {
        vm.keys(&["ctrl"])?;
        if vm
            .wait_for("the ring", Duration::from_secs(1), ring)
            .is_ok()
        {
            std::fs::copy(&vm.picture, vm.picture.with_extension("ring.ppm"))?;
            seen = true;
            break;
        }
    }
    ensure!(seen, "Ctrl did not show the pointer");
    vm.type_line("stormdesk-settings set appearance.high-contrast false")?;
    vm.wait_for("the usual contrast", STEP, |s| line(s, LIGHT.accent))?;
    // THEME-013-a: the panel's text in another font, and back.
    let menu = |s: &Screen| -> Vec<[u8; 3]> {
        (h - 70..h - 10)
            .flat_map(|y| (60..160).map(move |x| (x, y)))
            .map(|(x, y)| s.at(x, y))
            .collect()
    };
    let usual = menu(&vm.wait_for("the usual font", STEP, |_| true)?);
    vm.type_line("stormdesk-settings set appearance.font 'noto sans mono'")?;
    vm.wait_for("the panel in another font", STEP, |s| menu(s) != usual)?;
    picture(vm, "font")?;
    vm.type_line("stormdesk-settings set appearance.font ''")?;
    vm.wait_for("the usual font again", STEP, |s| menu(s) == usual)?;
    // PANEL-003: the clock's calendar, and Settings on the clock's page from it.
    vm.point(w - 80, h - 40, (w, h))?;
    vm.click()?;
    // Its card is 284 wide and 404 high in the corner: this is beside its last button.
    vm.wait_for("the calendar", STEP, |s| {
        is(s, w - 2 * 280, h - 2 * 54, LIGHT.surface[2])
    })?;
    picture(vm, "calendar")?;
    vm.keys(&["right"])?;
    picture(vm, "calendar-next")?;
    vm.point(w - 2 * 140, h - 2 * 80, (w, h))?;
    vm.click()?;
    vm.wait_for("Settings from the calendar", STEP, |s| {
        is(s, w - 40, h - 120, LIGHT.surface[0])
    })?;
    std::thread::sleep(Duration::from_secs(1));
    picture(vm, "time")?;
    // Its close button.
    vm.point(w - 2 * 20, 2 * 16, (w, h))?;
    vm.click()?;
    vm.wait_for("Settings closed", STEP, |s| {
        !is(s, w - 40, h - 120, LIGHT.surface[0])
    })?;
    // The terminal gets the keyboard again.
    vm.point(w / 2, h / 2 + 200, (w, h))?;
    vm.click()?;
    // SET-016: the Firewall page, and what it asks before the firewall is turned off.
    vm.type_line("stormdesk-settings --page firewall")?;
    vm.wait_for("the Firewall page", STEP, |s| {
        is(s, w - 40, h - 120, LIGHT.surface[0])
    })?;
    std::thread::sleep(Duration::from_secs(1));
    picture(vm, "firewall")?;
    // It is longer than this display: the wheel brings its end, and the first row back.
    let first = |s: &Screen| is(s, 2 * 624, 2 * 120, LIGHT.accent);
    vm.wait_for("the firewall's switch", STEP, first)?;
    vm.point(2 * 300, 2 * 400, (w, h))?;
    vm.wheel("wheel-down", 20)?;
    vm.wait_for("the end of the Firewall page", STEP, |s| !first(s))?;
    std::thread::sleep(Duration::from_secs(1));
    picture(vm, "firewall-end")?;
    vm.wheel("wheel-up", 20)?;
    vm.wait_for("the start of the Firewall page", STEP, first)?;
    std::thread::sleep(Duration::from_secs(1));
    // The switch at the end of its first row.
    vm.point(2 * 634, 2 * 122, (w, h))?;
    vm.click()?;
    // Beside the question's text, in the middle of the window.
    vm.wait_for("the question", STEP, |s| {
        is(s, w / 2 - 400, 2 * 296, LIGHT.surface[2])
    })?;
    picture(vm, "firewall-asked")?;
    vm.keys(&["esc"])?;
    vm.wait_for("the question gone", STEP, |s| {
        !is(s, w / 2 - 400, 2 * 296, LIGHT.surface[2]) && is(s, w - 40, h - 120, LIGHT.surface[0])
    })?;
    // What is behind the question changes a little as it goes.
    std::thread::sleep(Duration::from_secs(1));
    vm.point(w - 2 * 20, 2 * 16, (w, h))?;
    vm.click()?;
    vm.wait_for("the Firewall page closed", STEP, |s| {
        !is(s, w - 40, h - 120, LIGHT.surface[0])
    })?;
    // A click while the window goes would be on it, and nothing would have the keyboard (COMP-005).
    std::thread::sleep(Duration::from_secs(1));
    vm.point(w / 2, h / 2 + 200, (w, h))?;
    vm.click()?;
    vm.point(160, h - 2 * 496, (w, h))?;
    // SET-014-b: turned right by the command, the panel is at the display's left; and back.
    vm.type_line("stormdesk-settings monitor virtual-1 rotation=right")?;
    vm.wait_for("the panel at the left of the turned display", STEP, |s| {
        is(s, 71, 850, LIGHT.surface[1]) && !is(s, 160, 850, LIGHT.surface[1])
    })?;
    picture(vm, "turned-right")?;
    vm.type_line("stormdesk-settings monitor virtual-1 rotation=normal")?;
    vm.wait_for("the display upright", STEP, |s| line(s, LIGHT.accent))?;
    vm.type_line("exit")?;
    vm.wait_for("the terminal closed", STEP, |s| s.bare(w / 2, h / 2 + 200))?;

    // Settings, made to fit: its Displays page has the scale in use.
    vm.keys(&["meta_l"])?;
    vm.wait_for("the menu for Settings", STEP, |s| {
        is(s, 1200, h - 900, LIGHT.accent)
    })?;
    // #109: found by typing its name, with no click.
    vm.type_text("settings")?;
    std::thread::sleep(Duration::from_secs(1));
    picture(vm, "menu-found")?;
    vm.keys(&["ret"])?;
    vm.wait_for("Settings", STEP, |s| {
        is(s, w - 40, h - 120, LIGHT.surface[0])
    })?;
    picture(vm, "tiles")?;
    // The third tile of its first row, below the title bar.
    vm.point(2 * (24 + 2 * 184 + 84), 2 * (32 + 132), (w, h))?;
    vm.click()?;
    std::thread::sleep(Duration::from_secs(1));
    picture(vm, "displays")?;

    // THEME-012-a: from the first page, the largest text, for all of it at once.
    let page = |vm: &mut Vm, tile: usize| -> Result<()> {
        vm.point(2 * 60, 2 * (32 + 40), (w, h))?;
        vm.click()?;
        std::thread::sleep(Duration::from_secs(1));
        vm.point(2 * (24 + tile * 184 + 84), 2 * (32 + 132), (w, h))?;
        vm.click()?;
        std::thread::sleep(Duration::from_secs(1));
        Ok(())
    };
    page(vm, 3)?;
    picture(vm, "mouse")?;
    // SET-013: the sixth tile, the second of the second row.
    vm.point(2 * 60, 2 * (32 + 40), (w, h))?;
    vm.click()?;
    std::thread::sleep(Duration::from_secs(1));
    vm.point(2 * (24 + 184 + 84), 2 * (32 + 132 + 136), (w, h))?;
    vm.click()?;
    picture(vm, "accessibility")?;
    page(vm, 0)?;
    picture(vm, "appearance")?;
    // Its rows begin right below Light and Dark: here is the first one's list.
    vm.wait_for("the first row at the top", STEP, |s| {
        is(s, 2 * 505, 2 * (32 + 120), LIGHT.surface[1])
    })?;
    // The second row has the size of text, and the list its fifth.
    vm.point(2 * 580, 2 * (32 + 172), (w, h))?;
    vm.click()?;
    std::thread::sleep(Duration::from_secs(1));
    picture(vm, "sizes")?;
    vm.point(2 * 580, 2 * (32 + 332), (w, h))?;
    vm.click()?;
    std::thread::sleep(Duration::from_secs(2));
    picture(vm, "large")?;
    // The Displays page still has room for its last row, the buttons: they end above the panel.
    page(vm, 2)?;
    picture(vm, "large-displays")?;
    vm.wait_for("the Displays page's buttons above the panel", STEP, |s| {
        let button = |y: &usize| is(s, 2 * 60, *y, LIGHT.surface[2]);
        let end = (h / 2..h - 80).rev().find(button);
        end.is_some_and(|y| (h - 260..h - 86).contains(&y))
    })?;
    // SET-011-a: more rows than there is room for; the keyboard goes down to those below.
    page(vm, 3)?;
    picture(vm, "large-mouse")?;
    for _ in 0..10 {
        vm.keys(&["tab"])?;
    }
    picture(vm, "large-mouse-end")?;
    page(vm, 0)?;
    vm.keys(&["meta_l"])?;
    // The first app is chosen: its row begins lower than with the usual size.
    vm.wait_for("the menu in large text", STEP, |s| {
        is(s, 1200, 400, LIGHT.accent)
    })?;
    picture(vm, "large-menu")?;
    vm.keys(&["esc"])?;
    // COMP-029-b: turned left, the desktop's bottom, with the panel, is at the display's right. This place
    // is between the window's button and the clock.
    vm.tell("turn-left")?;
    vm.wait_for("the panel at the right of the turned display", STEP, |s| {
        is(s, w - 72, 349, LIGHT.surface[1]) && !is(s, w - 160, 349, LIGHT.surface[1])
    })?;
    // COMP-029-c: the window's close button is on the display, at the turned top right.
    vm.wait_for("a window that fits the turned display", STEP, |s| {
        (20..44).any(|x| (24..56).any(|y| s.at(x, y)[1] < 100))
    })?;
    picture(vm, "turned")?;
    // Its Displays page there, by "All settings" and the third tile. A pointer with places goes over the
    // desktop as it is seen, which is 600 × 900 now.
    vm.point(60, 32 + 40, (600, 900))?;
    vm.click()?;
    std::thread::sleep(Duration::from_secs(1));
    vm.point(24 + 2 * 184 + 84, 32 + 132, (600, 900))?;
    vm.click()?;
    std::thread::sleep(Duration::from_secs(1));
    picture(vm, "turned-displays")?;
    println!("    all of it twice as large on a small screen: seen");
    Ok(())
}

/// BOOT-001-a: the boot screen, the log and several logins.
fn check_tabs(vm: &mut Vm) -> Result<()> {
    let is = |s: &Screen, x, y, Rgb(r, g, b): Rgb| s.at(x, y) == [r, g, b];
    // The bar's tabs are 96 wide; the one shown has a line under it. Near its left end,
    // the pointer in its middle does not cover it.
    let on = |tab: usize| move |s: &Screen| is(s, 96 * tab - 88, 38, DARK.accent);
    let error = |s: &Screen| {
        (60..s.height).any(|y| (s.width / 4..s.width * 3 / 4).any(|x| is(s, x, y, DARK.error)))
    };
    let first = vm.wait_for("the boot screen", BOOT, on(1))?;
    let size = (first.width, first.height);
    ensure!(!error(&first), "the boot screen begins with a failure");
    ensure!(logo(&first, vm.logo, false), "the boot screen has no logo");
    picture(vm, "boot")?;
    vm.tell("network-failed")?;
    vm.wait_for("the failure", STEP, |s| on(1)(s) && error(s))?;
    picture(vm, "failed")?;

    vm.keys(&["ctrl", "alt", "f2"])?;
    vm.wait_for("the log", STEP, on(2))?;
    picture(vm, "log")?;
    // The first login is ready by now, and still the failure stays on the display.
    vm.point(48, 20, size)?;
    vm.click()?;
    vm.wait_for("the boot screen again", STEP, |s| on(1)(s) && error(s))?;
    std::thread::sleep(Duration::from_secs(2));
    vm.wait_for("the failure still", STEP, |s| on(1)(s) && error(s))?;
    vm.keys(&["ctrl", "alt", "f3"])?;
    vm.wait_for("the login", STEP, greeter)?;
    picture(vm, "tab3")?;
    log_in(vm, 1)?;

    // Another login beside the session, for another user.
    vm.keys(&["ctrl", "alt", "f4"])?;
    vm.wait_for("another login", STEP, greeter)?;
    std::thread::sleep(Duration::from_secs(1));
    vm.type_line(PASSWORD)?;
    vm.wait_for("the refusal of a second session", STEP, |s| {
        greeter(s) && error(s)
    })?;
    picture(vm, "second")?;
    vm.keys(&["ctrl", "alt", "f3"])?;
    let Rgb(r, g, b) = LIGHT.surface[1];
    let desktop = |s: &Screen| s.at(s.width / 2, s.height - 20) == [r, g, b] && s.bare(100, 100);
    vm.wait_for("the session again", STEP, desktop)?;
    log_out(vm, size, ROW_ABOVE)?;
    vm.wait_for_log("the session ended", 1)?;
    vm.wait_for("the login after the session", STEP, greeter)?;
    println!("    boot screen, failure, log, four logins, a session beside them: seen");
    Ok(())
}

/// What the early boot screen says when it has a picture on a display.
const DRAWS: &str = "stormdesk-early: drawing on ";

/// BOOT-009-a, BOOT-009-c, BOOT-010-a: the boot screen from the initramfs on, on monitors that come
/// later too, and what follows takes its place.
fn check_early(vm: &mut Vm) -> Result<()> {
    early_to_failure(vm)?;
    // A device with one monitor connected; the other comes, goes and comes again.
    let second = format!("{DRAWS}card1,");
    vm.wait_for_log("guest: ready", 1)?;
    vm.tell("plug-two")?;
    vm.wait_for_log(&second, 1)?;
    vm.tell("late-in")?;
    vm.wait_for_log(&second, 2)?;
    vm.tell("late-out")?;
    // Longer than between two looks.
    std::thread::sleep(Duration::from_secs(1));
    vm.tell("late-in")?;
    vm.wait_for_log(&second, 3)?;
    vm.tell("unplug")?;
    std::thread::sleep(Duration::from_secs(1));
    println!("    boot screen on a monitor that comes later: seen");
    early_to_login(vm)
}

/// BOOT-009-b: on every display device.
fn check_early_two(vm: &mut Vm) -> Result<()> {
    for display in ["display0", "display1"] {
        vm.wait_for_on(display, "the early boot screen", BOOT, |s| {
            early(s, DARK.accent)
        })?;
    }
    println!("    boot screen on two display devices: seen");
    Ok(())
}

/// BOOT-009-d: with the kernel's simple driver for the firmware's framebuffer, then with the display's
/// own.
fn check_early_firmware(vm: &mut Vm) -> Result<()> {
    early_to_failure(vm)?;
    vm.wait_for_log(&format!("{DRAWS}card"), 2)?;
    vm.wait_for("the boot screen with the display's own driver", STEP, |s| {
        early(s, DARK.error)
    })?;
    picture(vm, "driver")?;
    vm.wait_for_log("guest: ready", 1)?;
    println!("    boot screen with the simple driver, then the display's own: seen");
    early_to_login(vm)
}

/// Whether the early boot screen shows, with something in this colour in its middle: the mark, the
/// progress bar and the ticks are there.
fn early(s: &Screen, colour: Rgb) -> bool {
    !is(s, 48, 38, DARK.accent) && middle(s, colour)
}

fn is(s: &Screen, x: usize, y: usize, Rgb(r, g, b): Rgb) -> bool {
    s.at(x, y) == [r, g, b]
}

fn middle(s: &Screen, colour: Rgb) -> bool {
    (60..s.height).any(|y| (s.width / 4..s.width * 3 / 4).any(|x| is(s, x, y, colour)))
}

/// From the start to a failure on the new root directory.
fn early_to_failure(vm: &mut Vm) -> Result<()> {
    let first = vm.wait_for("the early boot screen", BOOT, |s| early(s, DARK.accent))?;
    ensure!(
        logo(&first, vm.logo, false),
        "the early boot screen has no logo"
    );
    ensure!(
        !vm.log().contains("systemd["),
        "the first picture came after the initramfs"
    );
    picture(vm, "first")?;
    vm.wait_for("a failure on the early boot screen", BOOT, |s| {
        early(s, DARK.error)
    })?;
    picture(vm, "failed")
}

/// From there to the login.
fn early_to_login(vm: &mut Vm) -> Result<()> {
    let bar = |s: &Screen| is(s, 48, 38, DARK.accent);
    vm.tell("go-on")?;
    // As often as pictures can be taken, there is a boot screen on the display.
    let (looks, dark) = (Cell::new(0), Cell::new(0));
    // The first that has none is kept, to see what was there instead.
    let (now, without) = (
        vm.picture.clone(),
        vm.picture.with_extension("without.failure.ppm"),
    );
    vm.wait_for("the boot screen with its tabs", STEP, |s| {
        looks.set(looks.get() + 1);
        if !(middle(s, DARK.accent) && middle(s, DARK.error)) {
            if dark.get() == 0 {
                let _ = std::fs::copy(&now, &without);
            }
            dark.set(dark.get() + 1);
        }
        bar(s)
    })?;
    let (looks, dark) = (looks.get(), dark.get());
    picture(vm, "after")?;
    ensure!(
        dark == 0,
        "{dark} of {looks} pictures had no boot screen on them"
    );
    vm.tell("network-done")?;
    vm.wait_for("the login by itself", STEP, greeter)?;
    println!("    boot screen from the initramfs on, {looks} pictures until the next: seen");
    Ok(())
}

/// BOOT-004: a boot without a failure leads to the login by itself.
fn check_good_boot(vm: &mut Vm) -> Result<()> {
    let Rgb(r, g, b) = DARK.accent;
    let on = |tab: usize| move |s: &Screen| s.at(96 * tab - 88, 38) == [r, g, b];
    vm.wait_for("the boot screen", BOOT, on(1))?;
    vm.tell("network-done")?;
    // BOOT-010-b.
    let neither = Cell::new(0);
    vm.wait_for("the login by itself", STEP, |s| {
        let login = greeter(s);
        neither.set(neither.get() + usize::from(!login && !on(1)(s)));
        login
    })?;
    ensure!(
        neither.get() == 0,
        "{} pictures between the boot screen and the login had neither",
        neither.get()
    );
    let Rgb(r, g, b) = DARK.surface[1];
    let card = |s: &Screen| [-170, 170].map(|x| s.at_centre(x, 0)) == [[r, g, b]; 2];
    vm.wait_for("the login in the middle of the display", STEP, card)?;
    picture(vm, "login")?;
    log_in(vm, 1)?;
    println!("    a good boot leads to the login: seen");
    Ok(())
}

/// LOGIN-013-a: the desktop without a greeter before it, and the greeter after the logout.
fn check_automatic(vm: &mut Vm) -> Result<()> {
    vm.wait_for_log("guest: ready", 1)?;
    vm.tell("network-done")?;
    let Rgb(r, g, b) = LIGHT.surface[1];
    let (asked, booted, black) = (Cell::new(false), Cell::new(false), Cell::new(0));
    let desktop = vm.wait_for("the desktop by itself", BOOT, |s| {
        asked.set(asked.get() || greeter(s));
        // BOOT-010-b.
        booted.set(booted.get() || is(s, 8, 38, DARK.accent));
        let dark = (0..s.height).all(|y| (0..s.width).all(|x| s.at(x, y) == [0; 3]));
        black.set(black.get() + usize::from(booted.get() && dark));
        s.at(s.width / 2, s.height - 20) == [r, g, b] && s.bare(100, 100)
    })?;
    ensure!(!asked.get(), "the greeter showed before the desktop");
    ensure!(
        black.get() == 0,
        "{} pictures between the boot screen and the desktop were black",
        black.get()
    );
    ensure!(!vm.log().contains("root is taken"), "root was taken");
    vm.wait_for_log("pam-session: open stormdesk-autologin ann tty3", 1)?;
    std::thread::sleep(Duration::from_secs(1));
    let size = (desktop.width, desktop.height);
    refused_in_settings(vm, size)?;
    log_out(vm, size, ROW_ABOVE)?;
    vm.wait_for_log("pam-session: closed, 0", 1)?;
    vm.wait_for("the greeter after the logout", STEP, greeter)?;
    println!("    logged in without being asked, the greeter after the logout: seen");
    // LOGIN-016: no password in /etc/shadow opens this account, but PAM says yes to one.
    std::thread::sleep(Duration::from_secs(1));
    vm.type_line("old")?;
    vm.wait_for_log("the password has to be changed", 1)?;
    picture(vm, "has-to-change")?;
    vm.type_line("wrong")?;
    vm.wait_for_log("a login was refused", 1)?;
    std::thread::sleep(Duration::from_secs(1));
    log_in(vm, 1)?;
    vm.wait_for_log("pam-session: open --authenticated stormdesk ann", 1)?;
    log_out(vm, size, ROW_ABOVE)?;
    vm.wait_for_log("pam-session: closed, 0", 2)?;
    vm.wait_for("the greeter after that", STEP, greeter)?;
    println!("    a login through PAM, and a password that has to be changed: seen");
    Ok(())
}

/// SET-010-a: the Users page asks for a password, and says that this user's does not do.
fn refused_in_settings(vm: &mut Vm, (w, h): (usize, usize)) -> Result<()> {
    vm.keys(&["meta_l"])?;
    vm.wait_for("the menu for Settings", STEP, |s| !s.bare(150, h - 60))?;
    vm.point(80, h - 464, (w, h))?;
    vm.click()?;
    // 900 × 600 below its title bar, centred above the panel.
    let (left, top) = ((w - 900) / 2, (h - 40 - 632) / 2);
    vm.wait_for("Settings", STEP, |s| {
        is(s, left + 800, top + 600, LIGHT.surface[0])
    })?;
    std::thread::sleep(Duration::from_secs(1));
    // Users is the fifth tile: the first of the second row.
    vm.point(left + 24 + 84, top + 32 + 132 + 136, (w, h))?;
    vm.click()?;
    std::thread::sleep(Duration::from_secs(1));
    // The only user's switch, which is on.
    let switch = (left + 634, top + 32 + 118);
    vm.wait_for("a switch that is on", STEP, |s| {
        (switch.0 - 16..switch.0).any(|x| is(s, x, switch.1, LIGHT.accent))
    })?;
    picture(vm, "users")?;
    vm.point(switch.0, switch.1, (w, h))?;
    vm.click()?;
    // The question is 380 × 190, in the middle of the page.
    vm.wait_for("the question for the password", STEP, |s| {
        is(s, w / 2 - 170, top + 32 + 300 + 80, LIGHT.surface[2])
    })?;
    picture(vm, "password")?;
    vm.type_line(PASSWORD)?;
    vm.wait_for("the refusal on the page", STEP, |s| {
        (top + 32..top + 232).any(|y| (left..left + 680).any(|x| is(s, x, y, LIGHT.error)))
    })?;
    picture(vm, "refused")?;
    vm.tell("login-conf")?;
    vm.wait_for_log(
        "login.conf: AutomaticLoginEnable=true AutomaticLogin=ann",
        1,
    )?;
    vm.point(left + 880, top + 16, (w, h))?;
    vm.click()?;
    vm.wait_for("Settings closed", STEP, |s| s.bare(w / 2, h / 2))?;
    println!("    the Users page, and a password that does not do: seen");
    Ok(())
}

fn log_in(vm: &mut Vm, times: usize) -> Result<()> {
    vm.type_line(PASSWORD)?;
    vm.wait_for_log("logged in", times)?;
    let Rgb(r, g, b) = LIGHT.surface[1];
    vm.wait_for("the desktop", STEP, |s| {
        s.at(s.width / 2, s.height - 20) == [r, g, b] && s.bare(100, 100)
    })?;
    // Until the panel has the keyboard's shortcuts.
    std::thread::sleep(Duration::from_secs(1));
    Ok(())
}

/// Keep a picture, once what fades has faded.
fn picture(vm: &mut Vm, name: &str) -> Result<()> {
    std::thread::sleep(Duration::from_secs(1));
    vm.wait_for("a picture", STEP, |_| true)?;
    std::fs::copy(
        &vm.picture,
        vm.picture.with_extension(format!("{name}.ppm")),
    )?;
    Ok(())
}
