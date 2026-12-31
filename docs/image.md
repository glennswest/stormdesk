# The `desktop` image of StormCOS Lite

What stormcos-lite needs for it (#81, stormcos-lite#40). stormcos-lite writes the image itself, on StormKernel, on its
branch `work/desktop-51` (stormcos-lite#51); its first try is under way (2026-12-25). What follows is what our packages
need on either kernel, and an example.

## Packages

`packages/groups.toml`:

```toml
[groups.desktop]
name = "Desktop"
description = "The stormdesk desktop: boot screen, login, session and terminal"
packages = ["stormdesk", "stormdesk-greeter", "stormdesk-terminal"]

[elsewhere]
stormdesk = "stormdesk#80"
stormdesk-greeter = "stormdesk#80"
stormdesk-terminal = "stormdesk#80"
```

`images/desktop.toml`:

```toml
# The base and the desktop (stormdesk docs/image.md).
name = "desktop"
config = "channels"
repositories = ["baseos-dev", "appstream-dev", "stormdesk-dev", "forge-fedora", "forge-updates"]
groups = ["core", "desktop"]
packages = []
arch = "x86_64"
```

- `stormdesk-dev` is stream `dev` of forge's `stormdesk` channel.
- The programs are static and without C (ADR-0016, ADR-0017), so they bring no C library.
- The session brings its own message bus, `stormdesk-bus` (ADR-0018). It starts no services by name.
- The keymaps and fonts come as requirements, from Fedora. There is no Mesa. Fedora's `xkeyboard-config` needs stormdnf
  from 28ba805 on (stormdnf#24). Without keymaps the compositor ends at its start.

## The machine

- **Init:** the greeter's package starts `stormdesk-login.service` (also `display-manager.service`) with `graphical.target`, so the image boots to
  that target, with rustysd (stormcos-lite#44). An init without units runs `/usr/bin/stormdesk-login --tabs` as
  root and starts it again when it ends.
- **No console login on tty1 to tty6.** The one on the serial console stays.
- **Kernel:** a DRM driver with dumb buffers (`virtio-gpu` or `bochs` on a VM), `evdev`, and the
  keyboard's and mouse's drivers (`atkbd`, `psmouse`, `usbhid`, `virtio_input`), loaded before the login starts.
- **Mounted:** `/dev`, `/dev/pts`, `/proc`, `/sys`, and a writable `/run` and `/tmp`.
- **The devices' groups:** `/etc/group` has `video` and `input`, `/dev/dri/*` belongs to `video` and
  `/dev/input/event*` to `input`, both readable and writable for the group, also for devices that come later. The
  greeter and the session are not root and open them by these groups (LOGIN-007). On Fedora udev does this; an
  image without udev needs something else that does (stormcos-lite#51).
- **An account to log in with:** an ID from 1000 on, a shell, a home directory of its own and a password in
  `/etc/shadow` (yescrypt, SHA-512 or SHA-256).
- **The boot screen from the initramfs on:** put its files into the initramfs's tree with
  `ROOT/usr/libexec/stormdesk/early-files ROOT TREE` (the program, 10 MiB, one
  font, and the operating system's name and logo), where ROOT is the composed root. Early init starts `/usr/bin/stormdesk-early` in the background,
  once `/dev`, `/sys` and `/run` are mounted and, on StormKernel, the modules for sockets, terminals and the display are
  loaded; it does not end it at `switch_root`, and `/run` goes along. `packaging/lite-boot-screen.patch` does this in Lite (stormcos-lite#107). The
  initramfs has the display's driver too, or the kernel has `simpledrm` or `efifb` built in. The kernel's
  text stays off the display with `quiet` and a console on the serial port.
- **The operating system's name and logo:** `/etc/os-release` with `NAME`, `PRETTY_NAME` and `LOGO`, and the icon `LOGO`
  names as `/usr/share/pixmaps/LOGO.svg` (or `.png`, or in an icon theme). They are on the boot screen, the login and
  About (THEME-010, #120). An initramfs made without `early-files` needs both files too.
- **Boot stages:** `/run/boot-status`, as Lite writes it (stormcos-lite#43). Without it the login just comes.

## Proof

On a pve VM with the image: boot screen, login, Terminal from the menu, `uname -a`, logout, back at the
login; a screenshot of each to the Screenbook. `packaging/prove_on_pve.py` does this, and goes to the log and
the second login (#82), with the disks that
`LITE_DISKS=1 packaging/prove_on_lite.sh` makes (`LITE_DISKS=only`: without its proof in QEMU). It passed on StormKernel
and Linux on 2026-12-30. stormcentral keeps the screens of each such run in its Screenbook.
`cargo xtask drm-test` goes the same way in QEMU with the
build's own programs.
