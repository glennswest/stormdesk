# The `desktop` image of StormCOS Lite

What stormcos-lite needs for it (#81, stormcos-lite#40). Nobody has composed or booted this yet.

## Packages

`packages/groups.toml`:

```toml
[groups.desktop]
name = "Desktop"
description = "The stormdesk desktop: boot screen, login, session and terminal"
packages = ["stormdesk", "stormdesk-greeter", "stormdesk-terminal", "dbus-daemon"]

[elsewhere]
stormdesk = "stormdesk#80"
stormdesk-greeter = "stormdesk#80"
stormdesk-terminal = "stormdesk#80"
dbus-daemon = "fedora"
```

`images/desktop.toml`:

```toml
# The base and the desktop (stormdesk docs/image.md).
name = "desktop"
config = "channels"
repositories = ["baseos-dev", "appstream-dev", "stormdesk-dev", "forge-fedora", "forge-updates"]
groups = ["core", "fedora-compat", "desktop"]
packages = []
arch = "x86_64"
```

- `stormdesk-dev` is stream `dev` of forge's `stormdesk` channel.
- `dbus-daemon` is named because a `Recommends:` may be left out; without it settings cannot be changed.
- The keymaps and fonts come as requirements, from Fedora. There is no Mesa.

## The machine

- **Init:** the greeter's package starts `stormdesk-login.service` with `graphical.target`, so the image boots to
  that target, with rustysd (stormcos-lite#44). An init without units runs `/usr/bin/stormdesk-login --tabs` as
  root and starts it again when it ends.
- **No console login on tty1 to tty6.** The one on the serial console stays.
- **Kernel, Linux for now:** a DRM driver with dumb buffers (`virtio-gpu` or `bochs` on a VM), `evdev`, and the
  keyboard's and mouse's drivers (`atkbd`, `psmouse`, `usbhid`, `virtio_input`), loaded before the login starts.
- **Mounted:** `/dev`, `/dev/pts`, `/proc`, `/sys`, and a writable `/run` and `/tmp`.
- **An account to log in with:** an ID from 1000 on, a shell, a home directory of its own and a password in
  `/etc/shadow` (yescrypt, SHA-512 or SHA-256).
- **The boot screen from the initramfs on:** put its files into the initramfs's tree with
  `ROOT/usr/libexec/stormdesk/early-files ROOT TREE` (the program, its libraries and one font: about 25 MiB, less
  when packed), where ROOT is the composed root. Early init starts `/usr/bin/stormdesk-early` in the background,
  once `/dev`, `/sys` and `/run` are mounted, and does not end it at `switch_root`; `/run` goes along. The
  initramfs has the display's driver too, or the kernel has `simpledrm` or `efifb` built in. The kernel's
  text stays off the display with `quiet` and a console on the serial port.
- **Boot stages:** `/run/boot-status`, as Lite writes it (stormcos-lite#43). Without it the login just comes.

## Proof

On a pve VM with the image: boot screen, login, Terminal from the menu, `uname -a`, logout, back at the
login; a screenshot of each to the Screenbook. `cargo xtask drm-test` goes the same way in QEMU with the
build's own programs.
