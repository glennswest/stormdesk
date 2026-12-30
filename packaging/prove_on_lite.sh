#!/usr/bin/env bash
# This commit's packages in StormCOS Lite's desktop image, on StormKernel and then Linux in QEMU, with Lite's own
# proof of the login on the screen and more of ours (#131, #146). On a build VM, from the checkout:
#   SC_BUILD_LARGE=1 SC_TOOLS=stormblock@golden-stormblock-59545e2efdb9 \
#   SC_BUILD_OUT=lite-proof.tar.gz SC_BUILD_OUT_TO=$PWD/tmp/lite-proof.tar.gz sc-build --wait packaging/prove_on_lite.sh
# lite-proof.tar.gz has the consoles' logs and the pictures. With LITE_DISKS=1 it also has disks/: the image for each
# kernel with a test account on it, for packaging/prove_on_pve.py (#81).
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
commit=$(git rev-parse HEAD)
# Its commit is a pin: the checks are put into its proof by the lines they come after.
LITE=${LITE:-13d89d3c2bdf591029cda6451c7e79aa7cfe68e2}
# Beside this checkout, as the path of a socket in it has to be short.
lite=$(dirname "$root")/stormcos-lite
[[ ! -e $lite ]] || { echo "$lite is there already" >&2; exit 2; }
git clone -q https://github.com/glennswest/stormcos-lite "$lite"
cd "$lite"
git checkout -q --detach "$LITE"
python3 - "$commit" <<'PATCH'
import re
import sys
from pathlib import Path

compose = Path("deploy/compose-images.sh")
text, pins = re.subn(r"^STORMDESK=[0-9a-f]{40}", f"STORMDESK={sys.argv[1]}", compose.read_text(), flags=re.M)
text, times = re.subn(r"--desktop --timeout 600", "--desktop --timeout 900", text)
assert (pins, times) == (1, 1), "compose-images.sh is not as expected"
compose.write_text(text)

proof = Path("tools/prove_image.py")
text = proof.read_text()
after = "    changed_password(args, machine, console, screen, logged)\n"
assert text.count(after) == 1, "prove_image.py is not as expected"
text = text.replace(after, f"    display_manager(console, screen, greeter)\n{after}    rules_of_pam(console, screen, logged, size)\n")
head, line, tail = text.partition("def changed_password(")
assert line, "prove_image.py is not as expected"
proof.write_text(head + '''def display_manager(console, screen, greeter):
    """stormdesk#131: the login by the name that a login screen has on every system."""
    pid = "$(systemctl show -P MainPID {})"
    console.run("dm-status", "systemctl status display-manager --no-pager | tee /tmp/dm; grep stormdesk-login /tmp/dm && grep -i 'active (running)' /tmp/dm")
    console.run("dm-same", f"P={pid.format('display-manager')}; echo $P >/run/dm-before; test $P != 0 && test $P = {pid.format('stormdesk-login')} && grep -x stormdesk-login /proc/$P/comm")
    # The boot screen's tab has a program of the same name, so there may be more than one.
    greeters = "grep -lx stormdesk-greet /proc/[0-9]*/comm 2>/dev/null"
    console.run("dm-greeters", f"{greeters} >/run/dm-greeters; cat /run/dm-greeters; test -s /run/dm-greeters")
    console.run("dm-restart", "systemctl restart display-manager && systemctl is-active display-manager stormdesk-login")
    console.run("dm-new", f"P={pid.format('stormdesk-login')}; echo $P after $(cat /run/dm-before); test $P != 0 && test $P != $(cat /run/dm-before)")
    console.run("dm-greeter", f"{greeters} >/tmp/now; cat /tmp/now; ! grep -Fxf /run/dm-greeters /tmp/now || exit 1; " + greeter)
    time.sleep(6)
    if (count := screen.colours("restarted")) < 20:
        raise ValueError(f"the screen has {count} colours and no login on it after the restart of display-manager")
    centred(screen, "restarted")
    if not logo_shown(screen, "restarted", True):
        raise ValueError("no login on the screen after the restart of display-manager")
    console.run("dm-reload", "systemctl daemon-reload && systemctl is-active display-manager; " + FAILURES)


def rules_of_pam(console, screen, logged, size):
    """stormdesk#146: what /etc/pam.d says counts for a login on the screen."""
    user, word = prove_live.USER, secrets.token_hex(8)

    def told(name, text, times):
        console.run(name, f"n=0; until test $({logged.format(text=text)}) = {times}; do n=$((n+1)); test $n -lt 30 || {{ tail -n 40 /tmp/login; exit 1; }}; sleep 1; done")
        time.sleep(3)
        screen.look(name)

    console.run("pam-session", f"journalctl -b --no-pager | grep 'pam_unix(stormdesk:session): session opened for user {user}'")
    # With somebody else there, the login on the screen has nobody chosen (LOGIN-001), and a password goes nowhere.
    console.run("pam-alone", "for F in passwd shadow; do grep -v '^bob:' /etc/$F >/run/$F; cat /run/$F >/etc/$F; rm /run/$F; done; ! grep '^bob:' /etc/passwd /etc/shadow && grep -c '^" + user + ":' /etc/shadow")
    screen.press("meta_l")
    time.sleep(3)
    screen.click(80, size[1] - 96, size)
    told("pam-logout", "the session ended", 2)
    time.sleep(5)
    console.run("pam-closed", f"journalctl -b --no-pager | grep 'pam_unix(stormdesk:session): session closed for user {user}'")
    console.run("pam-word", f"printf '{user}:{word}\\\\n' | chpasswd && touch /run/nologin")
    screen.line(word)
    told("pam-nologin", "a login was refused", 3)
    console.run("pam-expire", f"rm /run/nologin && passwd -e {user}")
    screen.line(word)
    told("pam-has-to-change", "the password has to be changed", 1)
    console.run("pam-changed", f"printf '{user}:{word}\\\\n' | chpasswd")
    screen.line(word)
    told("pam-logged-in", "logged in", 3)


''' + line + tail)
PATCH
python3 -m py_compile tools/prove_image.py
git diff --stat
# Its build takes no checkout with changes.
git -c user.name=stormdesk -c user.email=stormdesk@invalid commit -qam "stormdesk $commit and its checks"
passed=0
# Without the images that have no package of ours in them.
PACKAGES=only PROOFS=desktop deploy/build-lean-image.sh || passed=$?
mapfile -t proofs < <(cd tmp && find . -maxdepth 4 -type d -name 'desktop-*-proof')
echo "proofs: ${proofs[*]}"
if [[ ${LITE_DISKS:-} == 1 && $passed == 0 ]]; then
  mkdir tmp/disks
  python3 - <<'DISKS'
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, "tools")
import prove_live

for lane in ("stormkernel", "linux"):
    [image] = Path("tmp/lean-image/packaged", f"desktop-{lane}").glob("desktop-*-raw.img")
    disk = Path("tmp/disks", f"{lane}.raw")
    shutil.copyfile(image, disk)
    with tempfile.TemporaryDirectory() as scratch:
        # Made for this disk only, and worth nothing elsewhere.
        disk.with_suffix(".password").write_text(prove_live.put_person(disk, Path(scratch)))
DISKS
  proofs+=(./disks)
fi
tar -C tmp -S --exclude='*-proof/*.raw' -czf "$root/lite-proof.tar.gz" "${proofs[@]}"
exit "$passed"
