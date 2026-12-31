#!/usr/bin/env python3
"""StormCOS Lite's desktop image with our packages on a pve VM: the boot screen from the initramfs on, the log and the
logins (#82), the session, the terminal, the logout (#81).

  LITE_DISKS=1 packaging/prove_on_lite.sh           on a build VM, makes lite-proof.tar.gz with disks/
  packaging/prove_on_pve.py DISKS OUTPUT [KERNEL]   on the host that has `stormcentral`; KERNEL is stormkernel or linux
  BOOTS="tabs network" packaging/prove_on_pve.py …   only these boots

The machine's keyboard takes one text for each boot (stormcentral#2487), so each kernel boots seven times:
  password   the password is typed on the login; menu, terminal and logout by the pointer
  automatic  the automatic login (LOGIN-013); menu and terminal by the pointer, `uname -a` typed in it, logout
  tabs       from the boot screen to the log, and from there to the second login, where the password is typed
  network    on a machine with a network card: the login comes by itself, and the password is typed on it
  zone       the clock in the panel, its calendar, the Date & Time page: another zone, the network's time off, a refusal (#117)
  by-hand    the same page: the clock set by hand
  about      the name and the logo of the image on the boot screen, the login, in the menu and in About (#120)
  plugin     the Date & Time page in stormsettings; only if asked for, as the image has no such program: put it on a copy of the disk with
             debugfs -w -R "write stormsettings /usr/bin/stormsettings" "DISK?offset=…", and its mode, 0100755
All but "network" have no network card, so the boot screen stays, and says so (BOOT-004): a button on it is clicked first.
Until the login is there, pictures are taken as fast as they come, named by what the serial console had said by then.
root on the serial console says when each of these is due, and checks what came of it. The pictures are in OUTPUT, for
somebody to look at, and stormcentral keeps those of each run in its Screenbook.
"""

import json
import os
import re
import struct
import subprocess
import sys
import threading
import time
import zlib
from pathlib import Path

MACHINE = os.environ.get("MACHINE", "desktoptest1")
NETWORKED = os.environ.get("NETWORKED", "skboot1")
SIZE = (1280, 800)  # What the firmware gives the standard VGA card there.
USER = "ann"
LEASE = 1500
# The places are those of our own test (xtask/src/drm_vm/login.rs).
BUTTONS = {"see-log": (598, 608), "second-login": (336, 20)}
CLICKS = {"log-in": (696, 608), "menu": (40, SIZE[1] - 20), "terminal": (80, SIZE[1] - 496), "menu-again": (40, SIZE[1] - 20), "log-out": (80, SIZE[1] - 96)}
LOG = "journalctl -b -u stormdesk-login --no-pager"


def until(test, seconds):
    return f"n=0; until {test}; do n=$((n+1)); test $n -lt {seconds} || {{ {LOG} | tail -n 30; exit 1; }}; sleep 1; done"


def runs(name, owner=None):
    """A program of this name is there, and is `owner`'s. A kernel shortens a name to 15 letters."""
    mine = f' && test "$(stat -c %U $P)" = {owner}' if owner else ""
    return f"for P in /proc/[0-9]*; do test \"$(cat $P/comm 2>/dev/null)\" = {name[:15]}{mine} && echo yes; done | grep -q yes"


def said(text, times):
    return f"test \"$({LOG} | grep -c '{text}')\" = {times}"


def click(place):
    x, y = place
    move = [{"type": "abs", "data": {"axis": axis, "value": (2 * at + 1) * 0x7FFF // (2 * of)}}
            for axis, at, of in (("x", x, SIZE[0]), ("y", y, SIZE[1]))]
    button = [[{"type": "btn", "data": {"button": "left", "down": down}}] for down in (True, False)]
    return "\n".join(["pointer tablet", *(json.dumps(line) for line in (move, move, move, *button))]) + "\n"


def is_black(path):
    """Whether a picture (PNG, three bytes for a pixel) has nothing but black."""
    data, at, packed = path.read_bytes(), 8, b""
    while at < len(data):
        length, kind = struct.unpack(">I4s", data[at:at + 8])
        packed += data[at + 8:at + 8 + length] if kind == b"IDAT" else b""
        at += 12 + length
    width = struct.unpack(">I", data[16:20])[0] * 3 + 1
    lines = zlib.decompress(packed)
    # The first byte of a line is how it was packed. What is left of black is 0 in each way.
    return not any(any(lines[start + 1:start + width]) for start in range(0, len(lines), width))


# How far the boot is, by what the serial console says. The kernel may break into a line of the initramfs.
PHASES = (("initramfs", r"LITE_EARLY_BOOT_(?!SCREEN_FAILED)"), ("root", "LITE_EARLY_ROOT_FOUND"), ("services", r"rustysd\["),
          ("login-starts", r"Started stormdesk-login\.service"))


class Boot:
    """One run of the machine, with root's shell on its serial console."""

    def __init__(self, disk, password, typed, output, clicks, machine, more=()):
        self.machine, self.booting = machine, True
        self.output, self.text, self.at = output, "", 0
        output.mkdir(parents=True)
        inputs = []
        for name, place in clicks.items():
            path = output / f"{name}.input"
            path.write_text(click(place))
            inputs += ["--input-after", f"due-{name}-42", "--input", str(path)]
        self.log = (output / "run.log").open("wb")
        self.command = (
            ["stormcentral", "testhost", "boot", machine, *more, "--project", "stormdesk", "--image", str(disk), "--disk-bus", "ahci",
             "--display", "std", "--usb-controller", "xhci", "--usb-tablet", "--serial", "--lease", str(LEASE),
             "--expect", "proof-passed-42", "--fail", "proof-failed-42", "--type", typed + "\\n", "--type-after", "due-type-42", *inputs])
        self.start()
        self.console, self.id = None, self.started()
        print(f"  run {self.id}", flush=True)
        self.attach()
        self.pictures = threading.Thread(target=self.watch, daemon=True)
        self.pictures.start()
        self.wait(r"login:", 400)  # The kernel may say something right after it.
        self.type("root\r")
        self.wait(r"Password:", 30)
        self.type(password + "\r")
        self.wait(r"lite# ", 60)

    def start(self):
        self.run = subprocess.Popen(self.command, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)

    def started(self):
        # The image goes to the machine first, and the machine may be in use.
        for _ in range(900):
            found = re.search(r"serial console of (\S+) on ", (self.output / "run.log").read_text(errors="replace"))
            if found:
                return found[1]
            if self.run.poll() is not None:
                said = (self.output / "run.log").read_text(errors="replace")
                if not said.rstrip().endswith("one run at a time"):
                    raise ValueError("no boot: " + said[-600:])
                time.sleep(15)
                self.start()
            time.sleep(1)
        raise ValueError("the boot did not start in 15 minutes")

    def attach(self):
        for _ in range(100):
            console = subprocess.Popen(["stormcentral", "testhost", "serial", self.id], stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, stderr=self.log)
            time.sleep(3)
            if console.poll() is None:
                self.console = console
                threading.Thread(target=self.read, daemon=True).start()
                return
            if self.run.poll() is not None:
                break
        raise ValueError("no serial console")

    def read(self):
        while data := os.read(self.console.stdout.fileno(), 65536):
            self.text += data.decode(errors="replace")

    def type(self, text):
        self.console.stdin.write(text.encode())
        self.console.stdin.flush()

    def wait(self, pattern, seconds, failed="Kernel panic"):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            new = self.text[self.at:]
            if found := re.search(pattern, new):
                self.at += found.end()
                return
            if bad := re.search(failed, new):
                raise ValueError(f"{bad[0]}: {new[-1500:]}")
            if self.console.poll() is not None:
                raise ValueError("the serial console ended")
            time.sleep(0.2)
        raise ValueError(f"nothing like {pattern!r} in {seconds} s: {self.text[self.at:][-1500:]}")

    def check(self, name, command, seconds=90):
        # The typed line has no 42, so its echo cannot pass for the answer.
        self.type(f"( {command} ) && echo good-{name}-$((6*7)) || echo bad-{name}-$((6*7))\r")
        self.wait(f"good-{name}-42", seconds, failed=f"bad-{name}-42|Kernel panic")
        print(f"  {name}: yes", flush=True)

    def due(self, name):
        self.check(f"asked-{name}", f"echo due-{name}-$((6*7))")
        self.sent(name)

    def sent(self, name):
        """stormcentral says so in its log once the keys or the pointer have gone in."""
        for _ in range(120):
            if re.search(rf"'due-{name}-42' on serial: .*(typed|sent)", (self.output / "run.log").read_text(errors="replace")):
                return
            time.sleep(1)
        raise ValueError(f"{name} did not go in")

    def watch(self):
        """Pictures of the boot, until somebody looks for something."""
        (self.output / "boot").mkdir()
        number = 0
        while self.booting:
            phase = ["firmware"] + [name for name, line in PHASES if re.search(line, self.text)]
            path = self.output / "boot" / f"{number:03}-{phase[-1]}.png"
            taken = subprocess.run(["stormcentral", "testhost", "screen", self.machine, "--project", "stormdesk", "--out", str(path)],
                                   check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            number += taken.returncode == 0
            time.sleep(0.2)

    def look(self, name):
        self.booting = False
        self.pictures.join(120)
        self.never_black()
        path = self.output / f"{name}.png"
        subprocess.run(["stormcentral", "testhost", "screen", self.machine, "--project", "stormdesk", "--out", str(path)],
                       check=True, stdout=subprocess.DEVNULL, timeout=120)
        size = struct.unpack(">II", path.read_bytes()[16:24])
        if size != SIZE:
            raise ValueError(f"the display is {size}, and the places to click are for {SIZE}")

    def never_black(self):
        """BOOT-010: from the boot screen on, the display always shows something."""
        shown = [path for path in sorted((self.output / "boot").glob("*.png")) if not path.stem.endswith(("firmware", "initramfs", "root"))]
        if black := [path.name for path in shown if is_black(path)]:
            raise ValueError(f"the display was black: {' '.join(black)}")

    def close(self, passed):
        self.booting = False
        if self.console and self.console.poll() is None:
            self.type("journalctl -b -o short-precise --no-pager -u stormdesk-login\r")
            time.sleep(8)
        (self.output / "serial.log").write_text(self.text)
        if self.console and self.console.poll() is None:
            if passed:
                self.type("echo proof-passed-$((6*7))\r")
                time.sleep(8)
            self.console.stdin.close()
        elif self.id:
            subprocess.run(["stormcentral", "testhost", "boot-cancel", self.id], check=False)
        try:
            status = self.run.wait(300)
        finally:
            self.log.close()
            (self.output / "serial.log").write_text(self.text)
        if passed and status:
            raise ValueError(f"the run did not end as passed: {(self.output / 'run.log').read_text(errors='replace')[-600:]}")


def session(boot, typed):
    """In the session: the terminal by the pointer, what is typed in it, and the logout."""
    boot.check("session", until(runs("stormdesk-shell", USER), 60))
    time.sleep(8)
    boot.look("session")
    boot.due("menu")
    time.sleep(3)
    boot.look("menu")
    boot.due("terminal")
    boot.check("terminal", until(runs("stormdesk-terminal", USER), 30))
    time.sleep(4)
    if typed:
        boot.due("type")
        boot.check("uname", until(f"grep '^Linux ' /home/{USER}/out", 30) + f" && test $(stat -c %U /home/{USER}/out) = {USER}")
        time.sleep(2)
    boot.look("terminal")
    boot.due("menu-again")
    time.sleep(3)
    boot.look("menu-again")
    boot.due("log-out")
    none_ended(boot)
    boot.check("logged-out", until(said("the session ended", 1), 40))
    owned = f"for P in /proc/[0-9]*; do test \"$(stat -c %U $P 2>/dev/null)\" = {USER} && echo yes; done | grep -q yes"
    boot.check("nothing-left", until(f"! ( {owned} )", 20) + f"; ! test -e /run/user/$(id -u {USER})/bus")
    boot.check("greeter-again", until(runs("stormdesk-greeter"), 60))
    time.sleep(8)
    boot.look("login-again")


def early(boot):
    """BOOT-009, BOOT-010: the boot screen started in the initramfs, and ended once the login had the display."""
    if not re.search(PHASES[0][1], boot.text):
        raise ValueError("the initramfs did not start the boot screen")
    boot.check("early-ended", until("! cat /proc/[0-9]*/comm 2>/dev/null | grep -qx stormdesk-early", 40))


def ready(boot):
    # The boot screen, whose program has the same name, gives way to the login when every stage is done.
    done = """case "$(cat /run/boot-status)" in *'"System services"'*'"done"'*) true;; *) false;; esac"""
    boot.check("booted", until(done, 240), 260)
    boot.check("greeter", until(runs("stormdesk-greeter"), 60))
    early(boot)


def without_network(boot):
    ready(boot)
    boot.check("no-network", "grep -i 'no network card' /run/boot-status")
    time.sleep(8)
    boot.look("boot-screen")


def none_ended(boot):
    """The compositor starts a program that ended again, so nothing else would tell (#151). SIGTERM is from us, after a login."""
    boot.check("none-ended", f"! {LOG} | grep 'the shell exited' | grep -v SIGTERM")


def log_in(boot):
    none_ended(boot)
    time.sleep(8)
    boot.look("login")
    boot.due("type")
    boot.check("logged-in", until(said("logged in", 1), 40))


def with_password(boot):
    without_network(boot)
    boot.due("log-in")
    log_in(boot)
    session(boot, typed=False)


def tabs(boot):
    without_network(boot)
    boot.due("see-log")
    time.sleep(5)
    boot.look("log")
    boot.due("second-login")
    log_in(boot)
    boot.check("session", until(runs("stormdesk-shell", USER), 60))
    # Tab 4 is terminal 4: a program of the user has it open, or has it as its own (device 4, 4). StormKernel shows no environment.
    mine = f"for P in /proc/[0-9]*; do test \"$(stat -c %U $P 2>/dev/null)\" != {USER} || {{ ls -l $P/fd; cut -d' ' -f7 $P/stat; }} 2>/dev/null; done"
    boot.check("second-tab", f"{mine} | sort -u >/tmp/mine; grep tty /tmp/mine; grep -qE '/dev/tty4$|^1028$' /tmp/mine && ! grep -qE '/dev/tty3$|^1027$' /tmp/mine")
    time.sleep(8)
    boot.look("session")


def network(boot):
    ready(boot)
    boot.check("no-failure", "cat /run/boot-status; ! grep '\"failed\"' /run/boot-status")
    # Nobody clicks: the login is on the display by itself (BOOT-004).
    log_in(boot)
    boot.check("session", until(runs("stormdesk-shell", USER), 60))
    time.sleep(8)
    boot.look("session")


def automatic(boot):
    without_network(boot)
    boot.due("log-in")
    boot.check("automatic", f"stormdesk-login --automatic {USER} && systemctl restart display-manager")
    session(boot, typed=True)


# In the session: the panel's clock, the button in its calendar, and what is on Settings' page, whose window is in the middle.
CLOCK = {"log-in": (696, 608), "clock": (SIZE[0] - 40, SIZE[1] - 20), "time-page": (SIZE[0] - 140, SIZE[1] - 80)}
ZONE = CLOCK | {"city": (500, 317), "zone": (500, 364), "network": (824, 235), "refused": (824, 235)}
BY_HAND = CLOCK | {"network": (824, 235), "by-hand": (500, 280)}
ABOUT = {"log-in": (696, 608), "menu": (40, SIZE[1] - 20), "about": (548, SIZE[1] - 64)}
PLUGIN = CLOCK | {"city": (920, 644), "zone": (700, 664)}
BY_HAND_TIME = "2027-02-03 04:05"


def time_page(boot, app="stormdesk-settings"):
    """PANEL-003, SET-015: the panel in Central time, its calendar, and the page from it, over the system's own time service."""
    without_network(boot)
    boot.due("log-in")
    boot.check("administrator", f"usermod -aG wheel {USER} && timedatectl set-timezone America/Chicago && timedatectl")
    boot.check("automatic", f"stormdesk-login --automatic {USER} && systemctl restart display-manager")
    boot.check("session", until(runs("stormdesk-shell", USER), 60))
    time.sleep(8)
    boot.look("central")
    boot.due("clock")
    time.sleep(3)
    boot.look("calendar")
    boot.due("time-page")
    boot.check("settings", until(runs(app, USER), 30))
    time.sleep(4)
    boot.look("time-page")


def answered(line, answer):
    """The service's journal has who asked for what, and what it said."""
    return until(f"journalctl -b -u lite-timedate --no-pager | grep -F 'user '$(id -u {USER})': \"{line}\"' | grep -q '{answer}'", 20)


def zone(boot):
    time_page(boot)
    boot.due("city")
    boot.due("type")
    time.sleep(3)
    boot.look("found")
    boot.due("zone")
    boot.check("tokyo", answered("set-timezone Asia/Tokyo", '"ok":true') + " && timedatectl show | grep -x Timezone=Asia/Tokyo && test $(date +%z) = +0900")
    time.sleep(3)
    boot.look("tokyo")  # The panel's clock too, which was there before.
    boot.due("network")
    boot.check("by-hand", answered("set-ntp false", '"ok":true') + " && timedatectl show | grep -x NTP=no")
    time.sleep(2)
    boot.look("by-hand")
    boot.check("no-administrator", f"gpasswd -d {USER} wheel")
    boot.due("refused")
    boot.check("not-changed", answered("set-ntp true", '"ok":false') + " && timedatectl show | grep -x NTP=no")
    time.sleep(2)
    boot.look("refused")


def by_hand(boot):
    time_page(boot)
    boot.due("network")
    boot.check("network-off", answered("set-ntp false", '"ok":true'))
    boot.due("by-hand")
    boot.due("type")
    boot.check("set", answered(f"set-time {BY_HAND_TIME}:00", '"ok":true') + f" && date '+%F %H:%M %Z' | grep '^{BY_HAND_TIME[:15]}. CST$'")
    time.sleep(3)
    boot.look("set")


def about(boot):
    """THEME-010: the image's own name and logo, on the boot screen, the login, in the menu and in About."""
    without_network(boot)
    boot.check("os-release", "cat /etc/os-release && test -s /usr/share/pixmaps/$(sed -n 's/^LOGO=//p' /etc/os-release).svg")
    boot.due("log-in")
    log_in(boot)
    boot.check("session", until(runs("stormdesk-shell", USER), 60))
    time.sleep(8)
    boot.due("menu")
    time.sleep(3)
    boot.look("menu")
    boot.due("about")
    time.sleep(3)
    boot.look("about")


def plugin(boot):
    """SET-017: the calendar opens the page in stormsettings. For a disk that has that program too, in /usr/bin."""
    time_page(boot, "stormsettings")
    boot.check("page", runs("stormdesk-time-page", USER))
    boot.due("city")
    boot.due("type")
    time.sleep(3)
    boot.look("found")
    boot.due("zone")
    boot.check("tokyo", answered("set-timezone Asia/Tokyo", '"ok":true') + " && test $(date +%z) = +0900")
    time.sleep(3)
    boot.look("tokyo")


def main():
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    disks, output = Path(sys.argv[1]), Path(sys.argv[2])
    failed = []
    # StormKernel is the product and comes first; Linux is there to compare.
    for kernel in sys.argv[3:] or ("stormkernel", "linux"):
        password = (disks / f"{kernel}.password").read_text().strip()
        boots = {
            "password": (password, with_password, CLICKS, MACHINE),
            "automatic": ("uname -a | tee out", automatic, CLICKS, MACHINE),
            "tabs": (password, tabs, BUTTONS, MACHINE),
            "zone": ("tokyo", zone, ZONE, MACHINE),
            "by-hand": (BY_HAND_TIME, by_hand, BY_HAND, MACHINE),
            "about": (password, about, ABOUT, MACHINE),
            "plugin": ("tokyo", plugin, PLUGIN, MACHINE),
            "network": (password, network, {}, NETWORKED, ("--nic", "virtio")),
        }
        for name in os.environ.get("BOOTS", " ".join(name for name in boots if name != "plugin")).split():
            typed, steps, *where = boots[name]
            print(f"{kernel}, {name}:", flush=True)
            boot, passed = None, False
            try:
                boot = Boot(disks / f"{kernel}.raw", password, typed, output / f"{kernel}-{name}", *where)
                steps(boot)
                passed = True
            except (ValueError, OSError, subprocess.SubprocessError) as error:
                failed.append(f"{kernel}, {name}")
                print(f"  FAILED: {error}", flush=True)
            if boot:
                try:
                    boot.close(passed)
                except (ValueError, OSError, subprocess.SubprocessError) as error:
                    failed.append(f"{kernel}, {name}: its end")
                    print(f"  FAILED at its end: {error}", flush=True)
    print("FAILED: " + "; ".join(failed) if failed else "passed", flush=True)
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
