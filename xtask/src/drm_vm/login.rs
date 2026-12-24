//! LOGIN-009-a: from the greeter into a session and back, as a machine with `stormdesk-login`
//! does it, without a login service or a message bus. The account is the guest's only.

use super::*;
use std::cell::Cell;

/// The guest's own account, whose password is "storm".
const UID: u32 = 2000;
const HASH: &str = "$6$stormdesktest$GkeTNCTvYkrWIOFE6pAJ3CIm0cGwgJjsxIopXzbuM0VyRyYfCqE1h4a2obco4KKBx81PYgbenPO6.kMFoyLm/.";
const PASSWORD: &str = "storm";

type Check = fn(&mut Vm) -> Result<()>;

/// Each in a guest of its own, with the target it boots to.
pub(super) const CHECKS: [(&str, &str, Check); 4] = [
    ("login", "drm-test-login", check),
    ("tabs", "drm-test-tabs", check_tabs),
    ("good-boot", "drm-test-tabs", check_good_boot),
    ("early", "drm-test-early", check_early),
];

const PROGRAMS: [&str; 9] = [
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
# As init does, before anything else.
echo '{\"stage\":\"Network\",\"state\":\"working\"}' > /run/boot-status
if grep -q drm-test-early /proc/cmdline; then
  # The early boot screen still shows what init reports, on the new root directory.
  echo '{\"stage\":\"Network\",\"state\":\"failed\",\"reason\":\"no DHCP answer on eth0\"}' > /run/boot-status
  sleep 5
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
    // The session starts its own message bus (SESS-002).
    let bus = std::env::var_os("DBUS_DAEMON")
        .map_or_else(|| PathBuf::from("/usr/bin/dbus-daemon"), PathBuf::from);
    let ours = PROGRAMS.map(|name| (name, bin.join(name)));
    for (name, from) in ours.into_iter().chain([("dbus-daemon", bus)]) {
        let program = to.join(name);
        std::fs::copy(&from, &program)
            .with_context(|| format!("copying {} (scripts/dbus-daemon.sh)", from.display()))?;
        std::fs::set_permissions(&program, open())?;
    }
    Ok(())
}

pub(super) fn script() -> String {
    LOGIN.replace("@HASH@", HASH)
}

fn check(vm: &mut Vm) -> Result<()> {
    let is = |s: &Screen, x, y, Rgb(r, g, b): Rgb| s.at(x, y) == [r, g, b];
    // Inside the card's left edge, where nothing is written.
    let greeter = |s: &Screen| is(s, s.width / 2 - 170, s.height / 2, DARK.surface[1]);
    let first = vm.wait_for("the greeter", BOOT, greeter)?;
    let (w, h) = (first.width, first.height);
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
    // Terminal is the first favourite.
    vm.point(80, h - 450, (w, h))?;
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

    log_out(vm, (w, h))?;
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
    log_out(vm, (w, h))?;
    vm.wait_for_log("the session ended", 2)?;
    vm.wait_for("the greeter once more", STEP, greeter)?;
    vm.tell("kept")?;
    vm.wait_for_log("runtime directory: other", 2)?;
    println!("    greeter, refusal, login, terminal, settings, logout and login again: seen");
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
    vm.wait_for("the login", STEP, on(3))?;
    picture(vm, "tab3")?;
    log_in(vm, 1)?;

    // Another login beside the session, for another user.
    vm.keys(&["ctrl", "alt", "f4"])?;
    vm.wait_for("another login", STEP, on(4))?;
    std::thread::sleep(Duration::from_secs(1));
    vm.type_line(PASSWORD)?;
    vm.wait_for("the refusal of a second session", STEP, |s| {
        on(4)(s) && error(s)
    })?;
    picture(vm, "second")?;
    vm.keys(&["ctrl", "alt", "f3"])?;
    let Rgb(r, g, b) = LIGHT.surface[1];
    let desktop = |s: &Screen| s.at(s.width / 2, s.height - 20) == [r, g, b] && s.bare(100, 100);
    vm.wait_for("the session again", STEP, desktop)?;
    log_out(vm, size)?;
    vm.wait_for_log("the session ended", 1)?;
    vm.wait_for("the login after the session", STEP, on(3))?;
    println!("    boot screen, failure, log, four logins, a session beside them: seen");
    Ok(())
}

/// BOOT-009-a, BOOT-010-a: the boot screen from the initramfs on, and what follows takes its place.
fn check_early(vm: &mut Vm) -> Result<()> {
    let is = |s: &Screen, x, y, Rgb(r, g, b): Rgb| s.at(x, y) == [r, g, b];
    let bar = |s: &Screen| is(s, 48, 38, DARK.accent);
    // The mark, the progress bar and the ticks are in the middle.
    let middle = |s: &Screen, colour: Rgb| {
        (60..s.height).any(|y| (s.width / 4..s.width * 3 / 4).any(|x| is(s, x, y, colour)))
    };
    vm.wait_for("the early boot screen", BOOT, |s| {
        !bar(s) && middle(s, DARK.accent)
    })?;
    ensure!(
        !vm.log().contains("systemd["),
        "the first picture came after the initramfs"
    );
    picture(vm, "first")?;
    vm.wait_for("a failure on the early boot screen", BOOT, |s| {
        !bar(s) && middle(s, DARK.error)
    })?;
    picture(vm, "failed")?;
    // As often as pictures can be taken, there is a boot screen on the display.
    let (looks, dark) = (Cell::new(0), Cell::new(0));
    vm.wait_for("the boot screen with its tabs", STEP, |s| {
        looks.set(looks.get() + 1);
        if !(middle(s, DARK.accent) && middle(s, DARK.error)) {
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
    vm.wait_for("the login by itself", STEP, |s| is(s, 240, 38, DARK.accent))?;
    println!("    boot screen from the initramfs on, {looks} pictures until the next: seen");
    Ok(())
}

/// BOOT-004: a boot without a failure leads to the login by itself.
fn check_good_boot(vm: &mut Vm) -> Result<()> {
    let Rgb(r, g, b) = DARK.accent;
    let on = |tab: usize| move |s: &Screen| s.at(96 * tab - 88, 38) == [r, g, b];
    vm.wait_for("the boot screen", BOOT, on(1))?;
    vm.tell("network-done")?;
    vm.wait_for("the login by itself", STEP, on(3))?;
    std::thread::sleep(Duration::from_secs(1));
    log_in(vm, 1)?;
    println!("    a good boot leads to the login: seen");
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
