#!/usr/bin/env python3
"""Install stormdesk's packages from forge's channel on a live StormCOS Lite system (#80).

  packaging/prove_install.py LIVE.iso OUTPUT --ca CA.pem [--memory MIB]

Boots the ISO in QEMU, gives its shell the channel and forge's Fedora mirror, installs the three
packages with yum and runs what they brought. OUTPUT is a new directory: serial.log, result.json.
Needs qemu-system-x86_64, OVMF, /dev/kvm and a network that reaches forge.
"""
import argparse
import hashlib
import json
import re
import select
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

FORGE = "https://stormstar.storm1.g8.lo"
PACKAGES = "stormdesk stormdesk-greeter stormdesk-terminal"
PROMPT = "live# "
CA = "/etc/pki/stormstar/forge1-ca.crt"
KEYS = {
    "stormdesk": f"{FORGE}/channels/stormdesk/RPM-GPG-KEY-stormdesk",
    "appstream": f"{FORGE}/channels/appstream/RPM-GPG-KEY-appstream",
    "fedora-43": f"{FORGE}/mirrors/fedora-43/RPM-GPG-KEY-fedora-43",
}
REPOS = {
    "stormdesk-dev": (f"{FORGE}/channels/stormdesk/dev/$basearch/", "stormdesk", 1),
    # pam-session, which the login needs (ADR-0019).
    "appstream-dev": (f"{FORGE}/channels/appstream/dev/$basearch/", "appstream", 1),
    "forge-fedora": (f"{FORGE}/mirrors/fedora-43/fedora/$basearch/", "fedora-43", 0),
    "forge-updates": (f"{FORGE}/mirrors/fedora-43/updates/$basearch/", "fedora-43", 0),
}
CHECKS = (
    ("install", "yum -y " + " ".join(f"--repo {r}" for r in REPOS) + f" install {PACKAGES}"),
    ("listed", "yum list >/tmp/list && for p in " + PACKAGES + "; do grep \"^$p-0\" /tmp/list || exit 1; done"),
    # The live system has no C library (ADR-0016), and neither our packages nor what they need bring one.
    ("no-c", "if grep -E '^(glibc|musl|libgcc|libstdc|dbus-daemon)' /tmp/list; then exit 1; fi"),
    ("session", "stormdesk-session --help"),
    ("static", "for p in /usr/bin/stormdesk-*; do if grep -q ld-linux $p; then exit 1; fi; done"),
    ("files", "test -f /usr/share/wayland-sessions/stormdesk.desktop && test -x /usr/bin/stormdesk-login"
              " && test -f /usr/lib/systemd/system/graphical.target.wants/stormdesk-login.service"
              " && test $(readlink /usr/lib/systemd/system/display-manager.service) = stormdesk-login.service"),
)


def repo_file():
    return "".join(
        f"[{name}]\nname={name}\nbaseurl={url}\nenabled=1\ngpgcheck=1\nrepo_gpgcheck={signed}\n"
        f"gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-{key}\nsslcacert={CA}\n"
        for name, (url, key, signed) in REPOS.items())


class Machine:
    def __init__(self, args, scratch):
        path = Path(scratch) / "serial"
        shutil.copyfile(args.ovmf_vars, Path(scratch) / "vars.fd")
        self.log = (args.output / "serial.log").open("wb")
        self.text, self.cursor = "", 0
        self.deadline = time.monotonic() + args.timeout
        self.process = subprocess.Popen(
            ["qemu-system-x86_64", "-machine", "q35,accel=kvm", "-cpu", "host", "-smp", "4", "-m", str(args.memory),
             "-display", "none", "-monitor", "none", "-nodefaults",
             "-chardev", f"socket,id=ser,path={path},server=on,wait=on", "-serial", "chardev:ser",
             "-drive", f"if=pflash,format=raw,readonly=on,file={args.ovmf_code}",
             "-drive", f"if=pflash,format=raw,file={scratch}/vars.fd",
             "-drive", f"if=none,id=cd,format=raw,media=cdrom,readonly=on,file={args.iso}",
             "-device", "ide-cd,drive=cd,bus=ide.1",
             "-netdev", "user,id=net", "-device", "e1000e,netdev=net"], stdin=subprocess.DEVNULL)
        self.console = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        while True:
            try:
                self.console.connect(str(path))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if self.process.poll() is not None or time.monotonic() > self.deadline:
                    raise ValueError("QEMU did not start") from None
                time.sleep(0.1)

    def wait(self, wanted, failed="Kernel panic"):
        """Read until `wanted` comes after what was waited for before."""
        while True:
            found = re.compile(wanted, re.M).search(self.text, self.cursor)
            if found:
                self.cursor = found.end()
                return
            if re.compile(failed, re.M).search(self.text, self.cursor):
                raise ValueError(f"{failed} came before {wanted}")
            if time.monotonic() > self.deadline:
                raise ValueError(f"no {wanted} in time")
            if select.select([self.console], [], [], 0.5)[0]:
                data = self.console.recv(65536)
                if not data:
                    raise ValueError("QEMU ended")
                self.log.write(data)
                self.log.flush()
                self.text += data.decode(errors="replace")

    def shell(self, name, command):
        # What is typed has no 42, so its echo is not taken for the answer.
        self.console.sendall(f"( {command} ) && echo good-{name}-$((6*7)) || echo bad-{name}-$((6*7))\r".encode())
        self.wait(rf"(?:^|\r)good-{name}-42", failed=rf"(?:^|\r)bad-{name}-42")
        self.wait(PROMPT)

    def write(self, path, text):
        """A line at a time, as a console takes no more at once."""
        self.shell("dir", f"mkdir -p {Path(path).parent} && : >{path}")
        for line in text.splitlines():
            if "'" in line:
                raise ValueError(f"a quote in {path}")
            self.console.sendall(f"echo '{line}' >>{path}\r".encode())
            self.wait(PROMPT)

    def close(self):
        self.process.kill()
        self.process.wait()
        self.log.close()


def prove(args):
    context = ssl.create_default_context(cafile=str(args.ca))
    keys = {}
    for name, url in KEYS.items():
        with urllib.request.urlopen(url, context=context, timeout=30) as answer:
            keys[name] = answer.read().decode()
    args.output.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as scratch:
        machine = Machine(args, scratch)
        try:
            machine.wait(r"^LIVE-UP kernel=")
            machine.wait(r"LITE-NET \S+ up")
            machine.console.sendall(b"\r")
            machine.wait(PROMPT)
            machine.write(CA, args.ca.read_text())
            for name, key in keys.items():
                machine.write(f"/etc/pki/rpm-gpg/RPM-GPG-KEY-{name}", key)
            machine.write("/etc/yum.repos.d/stormdesk.repo", repo_file())
            for name, command in CHECKS:
                machine.shell(name, command)
                print(f"{name}: passed", flush=True)
            listed = sorted(set(re.findall(r"^(stormdesk\S*-0\S*)", machine.text, re.M)))
        finally:
            machine.close()
    with args.iso.open("rb") as iso:
        sha = hashlib.file_digest(iso, "sha256").hexdigest()
    result = {"iso_sha256": sha, "packages": listed, "checks": [name for name, _ in CHECKS], "passed": True}
    (args.output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("iso", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--ca", type=Path, required=True)
    parser.add_argument("--memory", type=int, default=6144)
    parser.add_argument("--timeout", type=int, default=1200)
    parser.add_argument("--ovmf-code", type=Path, default=Path("/usr/share/edk2/ovmf/OVMF_CODE.fd"))
    parser.add_argument("--ovmf-vars", type=Path, default=Path("/usr/share/edk2/ovmf/OVMF_VARS.fd"))
    args = parser.parse_args()
    try:
        prove(args)
    except (ValueError, OSError) as error:
        sys.exit(f"not proven: {error}")


if __name__ == "__main__":
    main()
