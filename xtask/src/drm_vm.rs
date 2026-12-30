//! `cargo xtask drm-test` (COMP-001-b, COMP-021-b, #6): the compositor's DRM/KMS backend on a
//! display.
//!
//! A QEMU guest boots this machine's kernel with this machine's files, read-only, as its root,
//! with changes kept in memory, and starts systemd. An ordinary user's login session on the first
//! virtual terminal, runs `stormdesk-session`: the services as units of the
//! user's systemd, the compositor with the shell on the guest's display, and a test window
//! (`examples/vm_client.rs`) as an autostart entry. At the end it logs out (#24). The test looks at the display itself
//! (QEMU's screendump), moves and clicks the guest's pointer, types on its keyboard, goes to
//! another virtual terminal and back, and plugs a second display device and its monitor in and
//! out. With the C libraries (ADR-0012) logind gives the session its devices; without them the user is
//! in the groups that own them. It needs `/dev/kvm`, `qemu-system-x86_64`, busybox and cpio, and no privileges.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use stormdesk_theme::{Background, DARK, HIGH_LIGHT, LIGHT, Rgb, Variant};

use crate::statics;

mod login;

/// Which build of the compositor is tested (ADR-0012).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Libraries {
    /// The C libraries, for every part that has one.
    C,
    /// Our own code, as it ships.
    Ours,
}

/// How the session is ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    LogOut,
    /// SIGTERM to the session, which passes it on to the compositor.
    Asked,
}

/// The displays tried, and how the session on each is ended.
const DISPLAYS: [(&str, End); 2] = [
    ("bochs-display", End::LogOut),
    ("virtio-gpu-pci", End::Asked),
];

/// The colours of `vm_client.rs`.
const SHOWN: [u8; 3] = [0x20, 0x40, 0x60];
const CLICKED: [u8; 3] = [0x20, 0x80, 0x40];
const TYPED: [u8; 3] = [0x80, 0x40, 0x20];

const BOOT: Duration = Duration::from_secs(120);
const STEP: Duration = Duration::from_secs(20);

/// The files of the operating system the guest is to be: its os-release and its logo (THEME-010).
const OS: &str = "xtask/os";

/// The colour of its logo: the first that is filled with it, which has to be its ground.
fn logo_colour(root: &Path) -> Result<[u8; 3]> {
    let logo = root.join(OS).join("usr/share/pixmaps/stormcos-lite.svg");
    let svg = std::fs::read_to_string(&logo).with_context(|| logo.display().to_string())?;
    let (_, rest) = svg
        .split_once("fill=\"#")
        .context("a logo without colour")?;
    let hex = rest.get(..6).context("a colour cut short")?;
    let [_, r, g, b] = u32::from_str_radix(hex, 16)?.to_be_bytes();
    Ok([r, g, b])
}

/// What the root file system needs before udev can load the rest.
const EARLY_MODULES: [&str; 4] = ["virtio_pci", "9pnet_virtio", "9p", "overlay"];
/// What the early boot screen needs beside those.
const DISPLAY_MODULES: [&str; 2] = ["virtio_gpu", "bochs"];

const INIT: &str = "#!/bin/busybox sh
/bin/busybox mkdir -p /proc /sys /dev /root
/bin/busybox mount -t proc proc /proc
/bin/busybox mount -t sysfs sys /sys
/bin/busybox mount -t devtmpfs dev /dev
while read -r m; do /bin/busybox insmod /modules/$m; done < /modules/order
early=
case $(/bin/busybox cat /proc/cmdline) in *drm-test-early*) early=1 ;; esac
if [ $early ]; then
  # The boot screen from here on (BOOT-009), with the stages as an init reports them.
  firmware=
  case $(/bin/busybox cat /proc/cmdline) in *display=firmware*) firmware=1 ;; esac
  # Where the firmware left a framebuffer, the kernel has its simple driver for that; the display's own
  # comes later.
  if [ -z $firmware ]; then
    while read -r m; do /bin/busybox insmod /modules/$m; done < /modules/display
  fi
  /bin/busybox mkdir -p /run
  /bin/busybox mount -t tmpfs run /run
  echo '{\"stage\":\"Hardware\",\"state\":\"done\"}
{\"stage\":\"Storage\",\"state\":\"working\"}' > /run/boot-status
  /usr/bin/stormdesk-early &
  /bin/busybox sleep 4
fi
/bin/busybox mkdir -p /host /rw
/bin/busybox mount -t 9p -o trans=virtio,version=9p2000.L,ro,cache=loose,msize=262144 host /host
/bin/busybox mount -t tmpfs tmpfs /rw
/bin/busybox mkdir -p /rw/upper /rw/work
/bin/busybox mount -t overlay -o lowerdir=/host,upperdir=/rw/upper,workdir=/rw/work root /root
/bin/busybox cp -r /etc /root/
# The operating system it is to be (THEME-010), in place of this machine's. The greeter's user reads it,
# whatever the umask of who made these files was.
/bin/busybox chmod 644 /usr/lib/os-release /usr/share/pixmaps/*
/bin/busybox rm -f /root/etc/os-release
/bin/busybox cp /usr/lib/os-release /root/etc/
/bin/busybox mkdir -p /root/usr/share/pixmaps /root/usr/lib/firmware/edid
# For a guest whose kernel is told to take it for its monitor's.
/bin/busybox cp /lib/firmware/edid/small.bin /root/usr/lib/firmware/edid/
/bin/busybox cp /usr/share/pixmaps/* /root/usr/share/pixmaps/
for d in proc sys dev; do /bin/busybox mount --move /$d /root/$d; done
if [ $early ]; then /bin/busybox mount --move /run /root/run; fi
exec /bin/busybox switch_root /root /usr/lib/systemd/systemd
";

/// Files the guest has in place of this machine's.
const ETC: [(&str, &str); 18] = [
    // This machine's disks are not there.
    ("fstab", ""),
    // A login session on the seat, without a password: no account is touched.
    (
        "pam.d/drm-test",
        "auth required pam_permit.so
account required pam_permit.so
session required pam_systemd.so class=user type=wayland
",
    ),
    // The same for the user's own systemd: the guest cannot read this machine's password file.
    (
        "pam.d/systemd-user",
        "auth required pam_permit.so
account required pam_permit.so
session required pam_systemd.so
",
    ),
    (
        "systemd/system/drm-test.target",
        "[Unit]
Requires=basic.target
Wants=drm-test-devices.service drm-test-desktop.service drm-test-commands.service
After=basic.target
AllowIsolate=yes
",
    ),
    (
        "systemd/system/drm-test-devices.service",
        "[Service]
Type=oneshot
RemainAfterExit=yes
StandardOutput=journal+console
StandardError=journal+console
ExecStart=-/usr/sbin/modprobe -a bochs virtio_gpu virtio_input evdev
ExecStart=/usr/bin/udevadm settle
ExecStart=/usr/bin/ls -l /dev/dri /dev/input
",
    ),
    (
        "systemd/system/drm-test-desktop.service",
        "[Unit]
Requires=drm-test-devices.service
Wants=systemd-logind.service
After=drm-test-devices.service systemd-logind.service systemd-user-sessions.service
[Service]
User=@USER@
PAMName=drm-test
@GROUPS@
TTYPath=/dev/tty1
StandardInput=tty-fail
StandardOutput=journal+console
StandardError=journal+console
ExecStart=/bin/bash @DIR@/desktop.sh
",
    ),
    (
        "systemd/system/drm-test-commands.service",
        "[Service]
StandardOutput=journal+console
StandardError=journal+console
ExecStart=/bin/bash @DIR@/commands.sh
",
    ),
    // The other way in: `stormdesk-login` (LOGIN-009-a).
    (
        "systemd/system/drm-test-login.target",
        "[Unit]
Requires=basic.target
Wants=drm-test-devices.service drm-test-login.service drm-test-commands.service
After=basic.target
AllowIsolate=yes
",
    ),
    (
        "systemd/system/drm-test-login.service",
        "[Unit]
Requires=drm-test-devices.service
After=drm-test-devices.service
[Service]
StandardOutput=journal+console
StandardError=journal+console
ExecStart=/bin/bash @DIR@/login.sh
",
    ),
    // The same with the boot screen, the log and four logins (BOOT-001-a).
    (
        "systemd/system/drm-test-tabs.target",
        "[Unit]
Requires=basic.target
Wants=drm-test-devices.service drm-test-tabs.service drm-test-commands.service
After=basic.target
AllowIsolate=yes
",
    ),
    (
        "systemd/system/drm-test-early.target",
        "[Unit]
Requires=basic.target
Wants=drm-test-devices.service drm-test-tabs.service drm-test-commands.service
After=basic.target
AllowIsolate=yes
",
    ),
    (
        "systemd/system/drm-test-tabs.service",
        "[Unit]
Requires=drm-test-devices.service
After=drm-test-devices.service
[Service]
StandardOutput=journal+console
StandardError=journal+console
ExecStart=/bin/bash @DIR@/login.sh --tabs
",
    ),
    // The same with a user who is logged in without being asked (LOGIN-013-a).
    (
        "systemd/system/drm-test-auto.target",
        "[Unit]
Requires=basic.target
Wants=drm-test-devices.service drm-test-tabs.service drm-test-commands.service
After=basic.target
AllowIsolate=yes
",
    ),
    // The session's units, with this build's programs (see `run`).
    (
        "systemd/user/stormdesk-settingsd.service",
        include_str!("../../data/systemd/user/stormdesk-settingsd.service"),
    ),
    (
        "systemd/user/stormdesk-notifyd.service",
        include_str!("../../data/systemd/user/stormdesk-notifyd.service"),
    ),
    (
        "systemd/user/stormdesk-session.target",
        include_str!("../../data/systemd/user/stormdesk-session.target"),
    ),
    // SESS-002: started with the session.
    (
        "xdg/autostart/vm-client.desktop",
        "[Desktop Entry]\nType=Application\nName=Test window\nOnlyShowIn=stormdesk;\n\
         Exec=\"@BIN@/examples/vm_client\"\n",
    ),
    (
        "xdg/autostart/not-here.desktop",
        "[Desktop Entry]\nType=Application\nName=Of another desktop\nOnlyShowIn=other;\n\
         Exec=/bin/bash -c \"echo wrongly started > /dev/console\"\n",
    ),
];

/// The user's session, and what it did, for the log (SESS-002, SESS-003).
const DESKTOP: &str = "export NO_COLOR=1 RUST_LOG=info XCURSOR_PATH='@ICONS@'
export XDG_DATA_DIRS='@ICONS@/../../data:@ICONS@/..:/usr/share'
@SEAT@
units='stormdesk-settingsd.service stormdesk-notifyd.service graphical-session.target'
(
    until systemctl --user -q is-active stormdesk-session.target; do sleep 0.2; done
    echo units: $(systemctl --user is-active $units)
    echo environment: $(systemctl --user show-environment | grep -E '^(WAYLAND_DISPLAY|XDG_CURRENT_DESKTOP|XDG_SESSION_TYPE)=' | sort)
) &
'@BIN@/stormdesk-session'
echo session over: $? $(systemctl --user is-active $units)
echo environment left: $(systemctl --user show-environment | grep -c '^WAYLAND_DISPLAY=')
";

/// What the test has the guest do, as root.
const COMMANDS: &str = "card=/sys/kernel/config/vkms/second
(
    # For the log: why units failed, if any did.
    sleep 15
    for unit in $(systemctl --failed --plain --no-legend | cut -d' ' -f1); do
        systemctl status -n 20 --no-pager $unit
    done
) &
exec < /dev/ttyS1
echo \"guest: ready\"
while read -r command; do
    echo \"guest: $command\"
    case $command in
    plug)
        # A second display device with one monitor.
        modprobe vkms create_default_dev=0
        mountpoint -q /sys/kernel/config || mount -t configfs config /sys/kernel/config
        mkdir $card $card/planes/p $card/crtcs/c $card/encoders/e $card/connectors/k
        echo 1 > $card/planes/p/type
        ln -s $card/crtcs/c $card/planes/p/possible_crtcs/c
        ln -s $card/crtcs/c $card/encoders/e/possible_crtcs/c
        ln -s $card/encoders/e $card/connectors/k/possible_encoders/e
        echo 1 > $card/enabled ;;
    monitor-out) echo 2 > $card/connectors/k/status ;;
    monitor-in) echo 1 > $card/connectors/k/status ;;
    unplug) echo 0 > $card/enabled ;;
    plug-two)
        # One with two monitors, of which one is not connected yet.
        modprobe vkms create_default_dev=0
        mountpoint -q /sys/kernel/config || mount -t configfs config /sys/kernel/config
        mkdir $card
        for n in 1 2; do
            mkdir $card/planes/p$n $card/crtcs/c$n $card/encoders/e$n $card/connectors/k$n
            echo 1 > $card/planes/p$n/type
            ln -s $card/crtcs/c$n $card/planes/p$n/possible_crtcs/c
            ln -s $card/crtcs/c$n $card/encoders/e$n/possible_crtcs/c
            ln -s $card/encoders/e$n $card/connectors/k$n/possible_encoders/e
        done
        echo 2 > $card/connectors/k2/status
        echo 1 > $card/enabled ;;
    turn-left)
        # COMP-029, as the Displays page saves it.
        for c in /sys/class/drm/card*-*; do
            if grep -qx connected $c/status; then basename $c | sed 's/^card[0-9]*-//' > /run/connector; fi
        done
        install -d -o 2000 -g 2000 /home/ann/.config /home/ann/.config/stormdesk
        printf '[[arrangement]]\\n[[arrangement.monitor]]\\nconnector = \"%s\"\\nx = 0\\ny = 0\\nrotation = \"left\"\\n' \
            \"$(cat /run/connector)\" > /home/ann/.config/stormdesk/displays.toml
        chown 2000:2000 /home/ann/.config/stormdesk/displays.toml ;;
    late-out) echo 2 > $card/connectors/k2/status ;;
    late-in) echo 1 > $card/connectors/k2/status ;;
    go-on) touch /run/go-on ;;
    end)
        # The session, by the 15 characters the kernel keeps of its name.
        pkill -TERM -x stormdesk-sessi ;;
    network-*)
        # What init says of the network.
        stage() { echo \"{\\\"stage\\\":\\\"$1\\\",\\\"state\\\":\\\"$2\\\",\\\"reason\\\":\\\"$3\\\"}\"; }
        { stage Hardware done; stage Storage done
          stage Network ${command#network-} 'no DHCP answer on eth0'
          stage 'System services' done; } > /run/boot-status.new
        mv /run/boot-status.new /run/boot-status ;;
    read-out) echo \"written by $(stat -c %u /home/ann/out): $(cat /home/ann/out)\" ;;
    elsewhere)
        # Another session of the user, as over SSH.
        install -d -o 2000 -g 2000 -m 700 /run/user/2000
        echo other > /run/user/2000/kept
        setpriv --reuid 2000 --regid 2000 --clear-groups sleep 600 &
        echo \"another session: there\" ;;
    kept) echo \"runtime directory: $(cat /run/user/2000/kept)\" ;;
    login-conf) echo \"login.conf: $(grep -h ^Automatic /etc/stormdesk/login.conf | xargs)\" ;;
    runtime) [ -e /run/user/2000 ] || echo \"runtime directory: gone\" ;;
    see-tty2)
        until [ \"$(cat /sys/class/tty/tty0/active)\" = tty2 ]; do sleep 0.1; done
        echo \"guest: tty2 is shown\" ;;
    esac
done
";

/// Whether this machine can run the test.
pub fn available() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok()
        && Command::new("qemu-system-x86_64")
            .arg("--version")
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

/// Run the test. The guests' logs and pictures stay in `<target>/drm-test`.
pub fn run(root: &Path, libraries: Libraries) -> Result<()> {
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    // As it ships, it is linked with stormrt (ADR-0017); the C libraries are only there as shared ones.
    let bin = match libraries {
        Libraries::C => target.join("debug"),
        Libraries::Ours => target.join(statics::target()).join("debug"),
    };
    if libraries == Libraries::Ours {
        statics::check(root, &bin)?;
    }
    let dir = target.join("drm-test");
    std::fs::create_dir_all(&dir)?;
    let kernel_release = output(Command::new("uname").arg("-r"))?.trim().to_owned();
    let user = output(Command::new("id").arg("-un"))?.trim().to_owned();
    let fill = |text: &str| {
        text.replace("@BIN@", &bin.to_string_lossy())
            .replace("@ICONS@", &root.join("assets/icons").to_string_lossy())
            .replace("@DIR@", &dir.to_string_lossy())
            .replace("@USER@", &user)
            .replace(
                "@GROUPS@",
                match libraries {
                    Libraries::C => "",
                    Libraries::Ours => "SupplementaryGroups=video input",
                },
            )
            .replace(
                "@SEAT@",
                match libraries {
                    Libraries::C => "export LIBSEAT_BACKEND=logind",
                    Libraries::Ours => "",
                },
            )
            .replace(
                "ExecStart=/usr/bin/stormdesk-",
                &format!("ExecStart={}/stormdesk-", bin.display()),
            )
    };
    std::fs::write(dir.join("desktop.sh"), fill(DESKTOP))?;
    std::fs::write(dir.join("commands.sh"), fill(COMMANDS))?;
    std::fs::write(dir.join("login.sh"), fill(&login::script()))?;
    let logo = logo_colour(root)?;
    let initrd = initramfs(root, &bin, &dir, &kernel_release, &fill)?;
    for (display, end) in DISPLAYS {
        println!("==> drm-test on {display}, libraries: {libraries:?}");
        let machine = Machine {
            name: display,
            displays: &[display],
            firmware: false,
            small: false,
        };
        let mut vm = Vm::start(&dir, &machine, "drm-test", &kernel_release, &initrd, logo)?;
        let checked = check(&mut vm, libraries, end);
        told(&mut vm, checked)
            .with_context(|| format!("on {display}, libraries: {libraries:?}"))?;
    }
    // The daemon opens the devices with its own rights, as it ships (ADR-0012).
    if libraries == Libraries::Ours {
        let programs = dir.join("programs");
        login::install(&bin, &programs)?;
        for (machine, target, check) in login::CHECKS {
            let name = machine.name;
            println!("==> drm-test, {name}");
            let mut vm = Vm::start(&dir, &machine, target, &kernel_release, &initrd, logo)?;
            let checked = check(&mut vm);
            told(&mut vm, checked).with_context(|| format!("the {name} check"))?;
        }
        std::fs::remove_dir_all(&programs)?;
    }
    Ok(())
}

/// Print the end of the guest's log if the check failed, and keep a picture of its display.
fn told(vm: &mut Vm, checked: Result<()>) -> Result<()> {
    if checked.is_err() {
        let log = vm.log();
        let tail: Vec<&str> = log.lines().rev().take(80).collect();
        for line in tail.iter().rev() {
            eprintln!("guest| {line}");
        }
        let failure = vm.picture.with_extension("failure.ppm");
        match vm.qmp("screendump", json!({"filename": failure})) {
            Ok(_) => eprintln!("the display then: {}", failure.display()),
            Err(e) => eprintln!("no picture of the display then: {e:#}"),
        }
    }
    checked
}

fn check(vm: &mut Vm, libraries: Libraries, end: End) -> Result<()> {
    // The window opens centred, below its title bar.
    let first = vm.wait_for("the window", BOOT, |s| s.at_centre(0, 60) == SHOWN)?;
    let (w, h) = (first.width, first.height);
    println!("    the window is on the {w}x{h} display");
    vm.wait_for("the panel", STEP, |s| {
        (0..s.width).any(|x| !s.bare(x, s.height - 5))
    })?;
    vm.wait_for("the title bar", STEP, |s| {
        // Up from the middle to the window's top edge: the bar is above it.
        let x = s.width / 2 - 100;
        let top = (0..s.height / 2).rev().find(|y| s.at(x, *y) != SHOWN);
        top.is_some_and(|y| y > 80 && !s.bare(x, y - 8) && s.bare(x, y - 80))
    })?;

    vm.point(100, 100, (w, h))?;
    vm.wait_for("the pointer", STEP, |s| {
        (96..124).any(|x| (96..124).any(|y| !s.bare(x, y)))
    })?;
    vm.point(w / 2, h / 2 + 100, (w, h))?;
    vm.wait_for("the pointer to leave", STEP, |s| {
        (96..124).all(|x| (96..124).all(|y| s.bare(x, y)))
    })?;
    vm.click()?;
    vm.wait_for("the click", STEP, |s| s.at_centre(-100, 60) == CLICKED)?;
    // The click gave it the keyboard.
    vm.keys(&["a"])?;
    vm.wait_for("the key", STEP, |s| s.at_centre(-100, 60) == TYPED)?;

    // The panel's menu leads to About (MENU-012): the button at the menu's bottom right.
    vm.point(40, h - 20, (w, h))?;
    vm.click()?;
    // Its first app is in view, and selected: Enter starts it.
    let Rgb(r, g, b) = LIGHT.accent;
    vm.wait_for("the menu with its first app", STEP, |s| {
        // And Terminal, the first favourite, has its icon (THEME-005).
        !s.bare(150, h - 60)
            && s.at(600, h - 450) == [r, g, b]
            && s.at(34, h - 501) == [0x1c, 0x1c, 0x1a]
    })?;
    std::thread::sleep(Duration::from_secs(1));
    vm.wait_for("a picture of the menu", STEP, |_| true)?;
    std::fs::copy(&vm.picture, vm.picture.with_extension("menu.ppm"))?;
    vm.point(556, h - 64, (w, h))?;
    vm.click()?;
    vm.wait_for("the About window", STEP, |s| {
        // It is larger than the test's window and covers its left edge. The menu, which was there
        // too, has closed.
        let Rgb(r, g, b) = LIGHT.surface[0];
        s.bare(100, h - 100) && s.at(w / 2 - 250, h / 2) == [r, g, b]
    })?;
    std::thread::sleep(Duration::from_secs(1));
    vm.wait_for("a picture of it", STEP, |_| true)?;
    std::fs::copy(&vm.picture, vm.picture.with_extension("about.ppm"))?;
    // A click gives it the keyboard, and Esc closes it.
    vm.point(w / 2, h / 2 + 100, (w, h))?;
    vm.click()?;
    vm.keys(&["esc"])?;
    vm.wait_for("the About window closed", STEP, |s| {
        s.bare(w / 2 - 250, h / 2) && s.at_centre(-100, 60) == TYPED
    })?;

    dark_and_light(vm, (w, h), |s| s.at_centre(-100, 60) == TYPED)?;

    // To another virtual terminal and back (COMP-021-b).
    vm.keys(&["ctrl", "alt", "f2"])?;
    vm.wait_for_log("the seat went to another session", 1)?;
    vm.wait_for("the other terminal", STEP, |s| {
        s.at_centre(-100, 60) != TYPED && !s.bare(s.width / 2 - 100, s.height / 2 + 60)
    })?;
    vm.keys(&["alt", "f1"])?;
    vm.wait_for_log("the seat is ours", 1)?;
    // All of it, with nothing left of the other terminal, whose text is in the corner.
    vm.wait_for("the desktop again", STEP, |s| {
        s.at_centre(-100, 60) == TYPED
            && (0..s.height / 4).all(|y| (0..s.width / 4).all(|x| s.bare(x, y)))
    })?;
    vm.click()?;
    vm.wait_for("a click after coming back", STEP, |s| {
        s.at_centre(-100, 60) == CLICKED
    })?;

    // A second display device, its monitor out and in again, and the device gone.
    vm.wait_for_log("monitor driven", 1)?;
    vm.tell("plug")?;
    vm.wait_for_log("monitor driven", 2)?;
    // COMP-027-b: the second shows what the first does, and then has a part of its own again.
    vm.keys(&["meta_l", "p"])?;
    // COMP-027-d: it says so in the middle, left of its words here, and then no more.
    let Rgb(r, g, b) = LIGHT.surface[1];
    let says = |s: &Screen| s.at(w / 2 - 140, h / 2 + 20) == [r, g, b];
    vm.wait_for("the sign of how the monitors are used", STEP, says)?;
    std::fs::copy(&vm.picture, vm.picture.with_extension("sign.ppm"))?;
    vm.wait_for("the sign gone", STEP, |s| !says(s))?;
    vm.wait_for_log("monitor mirrors another", 1)?;
    vm.keys(&["meta_l", "p"])?;
    vm.wait_for_log("monitor mirrors no more", 1)?;
    vm.tell("monitor-out")?;
    vm.wait_for_log("monitor disconnected", 1)?;
    vm.tell("monitor-in")?;
    vm.wait_for_log("monitor driven", 3)?;
    vm.tell("unplug")?;
    vm.wait_for_log("display device removed", 1)?;
    vm.keys(&["a"])?;
    vm.wait_for("a key after the second display went", STEP, |s| {
        s.at_centre(-100, 60) == TYPED
    })?;
    // SESS-002, SESS-003: the services are units, with the session's environment.
    vm.wait_for_log("units: active active active", 1)?;
    vm.wait_for_log("environment: WAYLAND_DISPLAY=wayland-", 1)?;
    vm.wait_for_log("XDG_CURRENT_DESKTOP=stormdesk XDG_SESSION_TYPE=wayland", 1)?;
    ensure!(
        !vm.log().contains("wrongly started"),
        "another desktop's autostart entry was started"
    );
    if end == End::LogOut {
        // SESS-004: Log out, at the bottom left of the panel's menu. The window does not close the first
        // time it is asked, so after 10 s it is listed; Esc stays logged in.
        log_out(vm, (w, h), LAST_ROW)?;
        vm.wait_for("the menu closed", STEP, |s| s.bare(150, h - 60))?;
        vm.wait_for("the list of open windows", STEP, |s| !s.bare(150, h - 60))?;
        // Past its first frame.
        std::thread::sleep(Duration::from_secs(1));
        vm.wait_for("a picture of the list", STEP, |_| true)?;
        std::fs::copy(&vm.picture, vm.picture.with_extension("blocked.ppm"))?;
        vm.keys(&["esc"])?;
        vm.wait_for("the list closed", STEP, |s| s.bare(150, h - 60))?;
        ensure!(!vm.log().contains("session over"), "Esc logged out");
        // The second time it closes, which ends the session and its units.
        log_out(vm, (w, h), LAST_ROW)?;
    } else {
        vm.tell("end")?;
    }
    vm.wait_for_log("session over: 0 inactive inactive inactive", 1)?;
    vm.wait_for_log("environment left: 0", 1)?;
    println!("    session: units, environment, autostart, {end:?}: seen");
    if libraries == Libraries::Ours {
        // The terminal is given back (COMP-021-c): text is on it, and the kernel hears its keys,
        // which it did not while the compositor had them.
        vm.wait_for("the terminal's text", STEP, |s| {
            s.at_centre(-100, 60) != TYPED && !s.bare(s.width / 2 - 100, s.height / 2 + 60)
        })?;
        vm.keys(&["alt", "f2"])?;
        vm.tell("see-tty2")?;
        vm.wait_for_log("guest: tty2 is shown", 1)?;
        println!("    its terminal given back: seen");
    }
    println!("    window, panel, title bar, pointer, click and key: seen");
    println!("    another virtual terminal and back, a second display in and out: seen");
    Ok(())
}

/// SET-008-a: Settings, a favourite in the menu, turns the desktop dark and back.
fn dark_and_light(
    vm: &mut Vm,
    (w, h): (usize, usize),
    closed: impl Fn(&Screen) -> bool,
) -> Result<()> {
    let is = |s: &Screen, x, y, Rgb(r, g, b): Rgb| s.at(x, y) == [r, g, b];
    vm.keys(&["meta_l"])?;
    vm.wait_for("the menu for Settings", STEP, |s| !s.bare(150, h - 60))?;
    vm.point(80, h - 464, (w, h))?;
    vm.click()?;
    // 900 × 600 below its title bar, centred above the panel.
    let (left, top) = ((w - 900) / 2, (h - 40 - 632) / 2);
    let page = (left + 800, top + 600);
    vm.wait_for("Settings", STEP, |s| {
        is(s, page.0, page.1, LIGHT.surface[0])
    })?;
    std::thread::sleep(Duration::from_secs(1));
    vm.wait_for("a picture of every page's tile", STEP, |_| true)?;
    std::fs::copy(&vm.picture, vm.picture.with_extension("tiles.ppm"))?;
    // Appearance is the first tile; Light and Dark are the first things on its page.
    vm.point(left + 108, top + 32 + 132, (w, h))?;
    vm.click()?;
    let buttons = top + 32 + 84;
    vm.wait_for("the Appearance page", STEP, |s| {
        is(s, left + 30, buttons, LIGHT.accent)
    })?;
    vm.point(left + 148, buttons, (w, h))?;
    vm.click()?;
    vm.wait_for("a dark window and panel", STEP, |s| {
        is(s, page.0, page.1, DARK.surface[0]) && is(s, w / 2, h - 20, DARK.surface[1])
    })?;
    let background = Background::new(Variant::Dark, (w as u32, h as u32));
    // In the corner: the window is over the rest of a small display.
    vm.wait_for("a dark background", STEP, |s| {
        let near = |a: u8, b: u8| a.abs_diff(b) <= 1;
        let Rgb(r, g, b) = background.pixel(4, 4);
        let [x, y, z] = s.at(4, 4);
        near(x, r) && near(y, g) && near(z, b)
    })?;
    vm.keys(&["meta_l"])?;
    vm.wait_for("a dark menu", STEP, |s| is(s, 600, h - 450, DARK.accent))?;
    std::thread::sleep(Duration::from_secs(1));
    vm.wait_for("a picture of it all in dark", STEP, |_| true)?;
    std::fs::copy(&vm.picture, vm.picture.with_extension("dark.ppm"))?;
    vm.keys(&["esc"])?;
    vm.wait_for("the menu closed", STEP, |s| {
        !is(s, 600, h - 450, DARK.accent)
    })?;
    vm.point(left + 60, buttons, (w, h))?;
    vm.click()?;
    vm.wait_for("a light desktop", STEP, |s| {
        is(s, page.0, page.1, LIGHT.surface[0])
            && is(s, w / 2, h - 20, LIGHT.surface[1])
            && s.bare(4, 4)
    })?;
    std::thread::sleep(Duration::from_secs(1));
    vm.wait_for("a picture of Settings", STEP, |_| true)?;
    std::fs::copy(&vm.picture, vm.picture.with_extension("settings.ppm"))?;
    // Its close button.
    vm.point(left + 880, top + 16, (w, h))?;
    vm.click()?;
    vm.wait_for("Settings closed", STEP, |s| {
        s.bare(page.0, page.1) && closed(s)
    })?;
    vm.point(w / 2, h / 2 + 100, (w, h))
}

/// The last row at the left of the panel's menu, from the display's foot, and the one above it. Log
/// out is the last where the session cannot shut down the machine, else Shut down is.
const LAST_ROW: usize = 64;
const ROW_ABOVE: usize = 96;

/// Choose Log out, in this row of the panel's menu.
fn log_out(vm: &mut Vm, (w, h): (usize, usize), row: usize) -> Result<()> {
    // Super alone opens it (MENU-001-b).
    vm.keys(&["meta_l"])?;
    vm.wait_for("the menu again", STEP, |s| !s.bare(150, h - 60))?;
    vm.point(80, h - row, (w, h))?;
    vm.click()
}

/// A picture of the guest's display.
struct Screen {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
    /// What an empty desktop of its size shows (THEME-008).
    background: Background,
}

impl Screen {
    /// Read a binary PPM (P6), as QEMU writes it.
    fn parse(ppm: &[u8]) -> Result<Self> {
        let mut at = 0;
        let mut word = || -> Result<String> {
            let start = at;
            while ppm.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
                at += 1;
            }
            let w = String::from_utf8_lossy(&ppm[start..at]).into_owned();
            at += 1;
            ensure!(!w.is_empty(), "cut short");
            Ok(w)
        };
        ensure!(word()? == "P6", "not a PPM");
        let (width, height): (usize, usize) = (word()?.parse()?, word()?.parse()?);
        ensure!(word()? == "255", "not 8 bits a colour");
        let rgb = ppm[at.min(ppm.len())..].to_vec();
        ensure!(rgb.len() >= width * height * 3, "cut short");
        let size = (u32::try_from(width)?, u32::try_from(height)?);
        Ok(Self {
            width,
            height,
            rgb,
            background: Background::new(Variant::Light, size),
        })
    }

    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 3;
        match self.rgb.get(i..i + 3) {
            Some(p) if x < self.width => [p[0], p[1], p[2]],
            _ => [0; 3],
        }
    }

    /// Whether the desktop's background shows at this pixel.
    fn bare(&self, x: usize, y: usize) -> bool {
        let Rgb(r, g, b) = self.background.pixel(x as u32, y as u32);
        let near = |(a, b): (u8, u8)| a.abs_diff(b) <= 1;
        self.at(x, y).into_iter().zip([r, g, b]).all(near)
    }

    /// The pixel this far from the middle.
    fn at_centre(&self, dx: isize, dy: isize) -> [u8; 3] {
        self.at(
            (self.width / 2).saturating_add_signed(dx),
            (self.height / 2).saturating_add_signed(dy),
        )
    }
}

/// What a guest is started as.
struct Machine<'a> {
    /// What its log and pictures are called.
    name: &'a str,
    /// Its display devices. The first is the one looked at, the others are `display1` and so on.
    displays: &'a [&'a str],
    /// Started by UEFI firmware, which leaves a framebuffer. The display's driver comes late.
    firmware: bool,
    /// Its monitor is the small, dense one of [`small_monitor`].
    small: bool,
}

/// The UEFI firmware's code, where distributions put it.
const FIRMWARE: [&str; 2] = [
    "/usr/share/edk2/ovmf/OVMF_CODE.fd",
    "/usr/share/OVMF/OVMF_CODE.fd",
];

struct Vm {
    qemu: Child,
    qmp: BufReader<UnixStream>,
    commands: UnixStream,
    log: PathBuf,
    picture: PathBuf,
    /// The colour of its operating system's logo.
    logo: [u8; 3],
}

impl Vm {
    /// Boot `machine` to `<target>.target`.
    fn start(
        dir: &Path,
        machine: &Machine,
        target: &str,
        release: &str,
        initrd: &Path,
        logo: [u8; 3],
    ) -> Result<Self> {
        let name = machine.name;
        let log = dir.join(format!("{name}.log"));
        let picture = dir.join(format!("{name}.ppm"));
        // Socket paths are short of room, and the target directory may be deep.
        let sockets = std::env::temp_dir();
        let id = std::process::id();
        let qmp = sockets.join(format!("drm-test-{id}-qmp"));
        let tty = sockets.join(format!("drm-test-{id}-tty"));
        for f in [&log, &picture, &qmp, &tty] {
            let _ = std::fs::remove_file(f);
        }
        let kernel = [
            format!("/lib/modules/{release}/vmlinuz"),
            format!("/boot/vmlinuz-{release}"),
        ]
        .into_iter()
        .find(|k| std::fs::File::open(k).is_ok())
        .context("this machine's kernel cannot be read")?;
        let mut devices: Vec<String> = Vec::new();
        for (n, display) in machine.displays.iter().enumerate() {
            devices.extend(["-device".into(), format!("{display},id=display{n}")]);
        }
        if machine.firmware {
            let code = FIRMWARE.into_iter().find(|f| Path::new(f).exists());
            let code = code.context("no UEFI firmware (OVMF) here")?;
            // What it remembers, which it writes to.
            let memory = dir.join("firmware-variables.fd");
            std::fs::write(&memory, std::fs::read(code.replace("_CODE", "_VARS"))?)?;
            devices.extend([
                "-drive".into(),
                format!("if=pflash,format=raw,readonly=on,file={code}"),
                "-drive".into(),
                format!("if=pflash,format=raw,file={}", memory.display()),
            ]);
        }
        let shown = if machine.firmware {
            " display=firmware"
        } else if machine.small {
            " drm.edid_firmware=edid/small.bin"
        } else {
            ""
        };
        let mut qemu = Command::new("qemu-system-x86_64")
            .args(["-machine", "q35,accel=kvm", "-cpu", "host"])
            .args(["-m", "2048", "-smp", "4", "-nodefaults", "-no-reboot"])
            .args(["-display", "none"])
            .args(devices)
            .args(["-device", "virtio-tablet-pci"])
            .args(["-device", "virtio-keyboard-pci"])
            .args(["-kernel", &kernel, "-initrd"])
            .arg(initrd)
            .arg("-append")
            .arg(format!(
                "console=ttyS0 quiet selinux=0 panic=-1 systemd.unit={target}.target{shown}"
            ))
            .arg("-serial")
            .arg(format!("file:{}", log.display()))
            .arg("-serial")
            .arg(format!("unix:{},server=on,wait=off", tty.display()))
            .arg("-qmp")
            .arg(format!("unix:{},server=on,wait=off", qmp.display()))
            .args([
                "-virtfs",
                "local,path=/,mount_tag=host,security_model=none,readonly=on,multidevs=remap",
            ])
            .stdin(Stdio::null())
            .spawn()
            .context("starting QEMU")?;
        let connect = |path: &Path, qemu: &mut Child| -> Result<UnixStream> {
            let end = Instant::now() + STEP;
            loop {
                if let Ok(s) = UnixStream::connect(path) {
                    let _ = std::fs::remove_file(path);
                    return Ok(s);
                }
                if let Some(status) = qemu.try_wait()? {
                    bail!("QEMU ended: {status}");
                }
                if Instant::now() > end {
                    let _ = qemu.kill();
                    bail!("QEMU does not answer");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let control = connect(&qmp, &mut qemu)?;
        let commands = connect(&tty, &mut qemu)?;
        control.set_read_timeout(Some(STEP))?;
        let mut vm = Self {
            qemu,
            qmp: BufReader::new(control),
            commands,
            log,
            picture,
            logo,
        };
        // The greeting, then out of the negotiation.
        vm.reply()?;
        vm.qmp("qmp_capabilities", json!({}))?;
        Ok(vm)
    }

    fn reply(&mut self) -> Result<Value> {
        let mut line = String::new();
        ensure!(self.qmp.read_line(&mut line)? > 0, "QEMU ended");
        Ok(serde_json::from_str(&line)?)
    }

    fn qmp(&mut self, command: &str, arguments: Value) -> Result<()> {
        let message = json!({"execute": command, "arguments": arguments});
        writeln!(self.qmp.get_mut(), "{message}")?;
        loop {
            let reply = self.reply()?;
            if let Some(e) = reply.get("error") {
                bail!("{command}: {e}");
            }
            if reply.get("return").is_some() {
                return Ok(());
            }
        }
    }

    /// Put the pointer at a pixel of the display.
    fn point(&mut self, x: usize, y: usize, size: (usize, usize)) -> Result<()> {
        // Absolute axes run from 0 to 0x7fff; the middle of the pixel.
        let axis = |v: usize, of: usize| (2 * v + 1) * 0x7fff / (2 * of);
        self.qmp(
            "input-send-event",
            json!({"events": [
                {"type": "abs", "data": {"axis": "x", "value": axis(x, size.0)}},
                {"type": "abs", "data": {"axis": "y", "value": axis(y, size.1)}},
            ]}),
        )
    }

    fn click(&mut self) -> Result<()> {
        for down in [true, false] {
            self.qmp(
                "input-send-event",
                json!({"events": [{"type": "btn", "data": {"button": "left", "down": down}}]}),
            )?;
        }
        Ok(())
    }

    /// Turn the wheel, `wheel-up` or `wheel-down`, this many steps.
    fn wheel(&mut self, way: &str, steps: usize) -> Result<()> {
        for down in [true, false].repeat(steps) {
            self.qmp(
                "input-send-event",
                json!({"events": [{"type": "btn", "data": {"button": way, "down": down}}]}),
            )?;
        }
        Ok(())
    }

    /// Have the guest's script do something.
    fn tell(&mut self, command: &str) -> Result<()> {
        writeln!(self.commands, "{command}")?;
        Ok(())
    }

    fn log(&self) -> String {
        std::fs::read(&self.log)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    }

    /// Press these keys together and let go.
    fn keys(&mut self, keys: &[&str]) -> Result<()> {
        let keys: Vec<Value> = keys
            .iter()
            .map(|k| json!({"type": "qcode", "data": k}))
            .collect();
        self.qmp("send-key", json!({"keys": keys}))
    }

    /// Type `text` and Enter on a US keyboard.
    fn type_line(&mut self, text: &str) -> Result<()> {
        self.type_text(text)?;
        self.keys(&["ret"])
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        for c in text.chars() {
            let c = c.to_string();
            match c.as_str() {
                " " => self.keys(&["spc"])?,
                "-" => self.keys(&["minus"])?,
                "." => self.keys(&["dot"])?,
                "=" => self.keys(&["equal"])?,
                "'" => self.keys(&["apostrophe"])?,
                "|" => self.keys(&["shift", "backslash"])?,
                letter => self.keys(&[letter])?,
            }
            // Each is let go of before the next.
            std::thread::sleep(Duration::from_millis(150));
        }
        Ok(())
    }

    /// Wait until the guest's log has `text` this many times.
    fn wait_for_log(&mut self, text: &str, times: usize) -> Result<()> {
        let end = Instant::now() + STEP;
        while self.log().matches(text).count() < times {
            if let Some(status) = self.qemu.try_wait()? {
                bail!("the guest ended ({status}) before \"{text}\" was logged");
            }
            ensure!(
                Instant::now() < end,
                "the guest did not log \"{text}\" {times} times"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    /// Wait until the first display shows this.
    fn wait_for(
        &mut self,
        what: &str,
        limit: Duration,
        seen: impl Fn(&Screen) -> bool,
    ) -> Result<Screen> {
        self.wait_for_on("display0", what, limit, seen)
    }

    /// Wait until the display device called `display` shows this.
    fn wait_for_on(
        &mut self,
        display: &str,
        what: &str,
        limit: Duration,
        seen: impl Fn(&Screen) -> bool,
    ) -> Result<Screen> {
        let end = Instant::now() + limit;
        loop {
            if let Some(status) = self.qemu.try_wait()? {
                bail!("the guest ended ({status}) before {what} was seen");
            }
            // Before the guest has set a mode there may be no picture to take.
            let arguments = json!({"filename": self.picture, "device": display});
            let taken = self.qmp("screendump", arguments);
            if taken.is_ok()
                && let Ok(screen) = Screen::parse(&std::fs::read(&self.picture)?)
                && seen(&screen)
            {
                return Ok(screen);
            }
            if Instant::now() > end {
                bail!(
                    "{what} was not seen on the display (its picture: {})",
                    self.picture.display()
                );
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        let _ = self.qemu.kill();
        let _ = self.qemu.wait();
    }
}

fn output(command: &mut Command) -> Result<String> {
    let out = command
        .output()
        .with_context(|| format!("running {command:?}"))?;
    ensure!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Have the package's own script put the early boot screen into `tree`, from a root directory made
/// of this machine's fonts and this build's program.
fn early_files(root: &Path, bin: &Path, dir: &Path, tree: &Path) -> Result<()> {
    let packages = dir.join("packages");
    let _ = std::fs::remove_dir_all(&packages);
    std::fs::create_dir_all(packages.join("usr/bin"))?;
    std::fs::create_dir_all(packages.join("usr/share"))?;
    output(
        Command::new("cp")
            .arg("-r")
            .arg(root.join(OS).join("usr"))
            .arg(&packages),
    )?;
    std::os::unix::fs::symlink("/usr/share/fonts", packages.join("usr/share/fonts"))?;
    // Without what is for debuggers: it all has to fit into the guest's memory.
    output(
        Command::new("strip")
            .arg("-o")
            .arg(packages.join("usr/bin/stormdesk-early"))
            .arg(bin.join("stormdesk-early")),
    )?;
    output(
        Command::new(root.join("packaging/early-files.sh"))
            .arg(&packages)
            .arg(tree),
    )?;
    Ok(())
}

/// The size of [`small_monitor`]'s picture.
const SMALL_MODE: (u16, u16) = (1800, 1200);

/// What a monitor of 21 × 14 cm with [`SMALL_MODE`] pixels says of itself (VESA E-EDID 1.4, the base
/// block): as dense as a small tablet's (COMP-025).
fn small_monitor() -> [u8; 128] {
    // Pixels of a line and lines of a picture that are not shown.
    const BLANK: (u16, u16) = (160, 35);
    let mut b = [0u8; 128];
    b[..8].copy_from_slice(&[0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
    // Made by "TST", product 1, week 1 of 2026.
    let maker = (20u16 << 10) | (19 << 5) | 20;
    b[8..10].copy_from_slice(&maker.to_be_bytes());
    b[10] = 1;
    b[16..18].copy_from_slice(&[1, 36]);
    b[18..20].copy_from_slice(&[1, 4]);
    // Digital, 8 bits a colour; its size in cm; gamma 2.2; the first timing is its own, colours are sRGB.
    b[20..25].copy_from_slice(&[0xa0, 21, 14, 120, 0x06]);
    b[25..35].copy_from_slice(&[0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54]);
    // No standard timings.
    b[38..54].fill(1);
    let (w, h) = SMALL_MODE;
    let clock = u32::from(w + BLANK.0) * u32::from(h + BLANK.1) * 60 / 10_000;
    let low = |v: u16| v.to_le_bytes()[0];
    let high = |a: u16, b: u16| low(((a >> 8) << 4) | (b >> 8));
    let timing = &mut b[54..72];
    timing[..2].copy_from_slice(&clock.to_le_bytes()[..2]);
    timing[2..8].copy_from_slice(&[
        low(w),
        low(BLANK.0),
        high(w, BLANK.0),
        low(h),
        low(BLANK.1),
        high(h, BLANK.1),
    ]);
    // The pulses: 48 pixels after the picture and 32 long, 3 lines after it and 6 long.
    timing[8..12].copy_from_slice(&[48, 32, 0x36, 0]);
    // 210 × 140 mm, separate positive pulses.
    timing[12..18].copy_from_slice(&[210, 140, 0, 0, 0, 0x1e]);
    // Its name, and nothing in the other two places.
    b[72..77].copy_from_slice(&[0, 0, 0, 0xfc, 0]);
    b[77..90].copy_from_slice(b"Small screen\n");
    b[93] = 0x10;
    b[111] = 0x10;
    let sum = b.iter().fold(0u8, |sum, x| sum.wrapping_add(*x));
    b[127] = sum.wrapping_neg();
    b
}

/// The first files the guest has: busybox and what mounts the root file system.
fn initramfs(
    root: &Path,
    bin: &Path,
    dir: &Path,
    release: &str,
    fill: &impl Fn(&str) -> String,
) -> Result<PathBuf> {
    let tree = dir.join("initramfs");
    let _ = std::fs::remove_dir_all(&tree);
    std::fs::create_dir_all(tree.join("bin"))?;
    std::fs::create_dir_all(tree.join("modules"))?;
    let busybox = ["/usr/bin/busybox", "/usr/sbin/busybox"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .context("busybox is not installed")?;
    std::fs::copy(busybox, tree.join("bin/busybox"))?;
    let init = tree.join("init");
    std::fs::write(&init, INIT)?;
    for (name, text) in ETC {
        let file = tree.join("etc").join(name);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, fill(text))?;
    }
    output(Command::new("chmod").arg("755").arg(&init))?;
    // The guest's user reads some of these, whatever this process's umask is.
    output(
        Command::new("chmod")
            .args(["-R", "a+rX"])
            .arg(tree.join("etc")),
    )?;

    let edid = tree.join("lib/firmware/edid");
    std::fs::create_dir_all(&edid)?;
    std::fs::write(edid.join("small.bin"), small_monitor())?;

    early_files(root, bin, dir, &tree)?;

    let mut order: Vec<String> = Vec::new();
    let mut before = 0;
    for module in EARLY_MODULES.into_iter().chain(DISPLAY_MODULES) {
        let needs = output(Command::new("modprobe").args(["-S", release, "-D", module]))?;
        // "insmod PATH", or "builtin NAME" for what the kernel has.
        for path in needs.lines().filter_map(|l| l.strip_prefix("insmod ")) {
            let path = path.trim();
            let file = Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .context("a module without a name")?;
            let name = file
                .trim_end_matches(".xz")
                .trim_end_matches(".zst")
                .to_owned();
            if order.contains(&name) {
                continue;
            }
            let to = tree.join("modules").join(&name);
            let tool = match file.rsplit('.').next() {
                Some("xz") => Some("xz"),
                Some("zst") => Some("zstd"),
                _ => None,
            };
            match tool {
                None => {
                    std::fs::copy(path, &to)?;
                }
                Some(tool) => {
                    let out = std::fs::File::create(&to)?;
                    let status = Command::new(tool)
                        .args(["-dc", path])
                        .stdout(out)
                        .status()?;
                    ensure!(status.success(), "unpacking {path}");
                }
            }
            order.push(name);
        }
        if EARLY_MODULES.contains(&module) {
            before = order.len();
        }
    }
    let (first, display) = order.split_at(before);
    for (name, modules) in [("order", first), ("display", display)] {
        let list: String = modules.iter().map(|m| format!("{m}\n")).collect();
        std::fs::write(tree.join("modules").join(name), list)?;
    }

    let image = dir.join("initramfs.cpio");
    let status = Command::new("sh")
        .args(["-c", "find . | cpio -o -H newc --quiet > \"$1\"", "sh"])
        .arg(&image)
        .current_dir(&tree)
        .status()?;
    ensure!(status.success(), "packing the guest's first files");
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_read() -> Result<()> {
        let mut ppm = b"P6\n2 2\n255\n".to_vec();
        ppm.extend([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let s = Screen::parse(&ppm)?;
        assert_eq!((s.width, s.height), (2, 2));
        assert_eq!(s.at(1, 0), [4, 5, 6]);
        assert_eq!(s.at_centre(-1, 0), [7, 8, 9]);
        assert_eq!(s.at(2, 0), [0; 3], "outside");
        assert!(Screen::parse(&ppm[..ppm.len() - 1]).is_err());
        assert!(Screen::parse(b"P5\n1 1\n255\nx").is_err());
        assert!(Screen::parse(b"").is_err());
        Ok(())
    }
}
