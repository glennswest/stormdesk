# stormdesk

A Rust-first, traditional-layout desktop environment for Linux.

- **Compositor:** Wayland, built on Smithay
- **Shell and apps:** Slint UI over a toolkit-agnostic Rust model
- **Services:** Rust daemons over D-Bus (zbus)
- **Extensions:** Wasm components (wasmtime), capability-scoped
- **License:** MIT (see `LICENSE`; third-party licences enforced by `deny.toml`; Slint under its
  royalty-free licence, ADR-0002)

Status: pre-alpha, version 0.1.0. It is not yet a desktop you can log into: the compositor runs on
real monitors, headless or nested in another session, but there is no session manager, session file
or logout yet (#24, #25; #54). The list above is the design; what the code does today is below. See [PLAN.md](PLAN.md) for phases.

## What works today

| Crate | Today | Not built yet |
|---|---|---|
| `stormdesk-compositor` | On real monitors (`--backend drm`, ADR-0011: every connected monitor of the seat's display devices an output, plugged in and out while it runs; drawn on the CPU, only what changed; pointers, touchpads, keyboards and touch screens; the seat, devices, input, keymaps and drawing all in Rust, ADR-0012; Ctrl+Alt+F1 to F12 to other virtual terminals and back), headless, or nested in another Wayland session (`--backend nested`: each output a window there, drawn in software, the host's pointer, wheel and keys as input, ADR-0010): virtual outputs (`--size` takes several), each with its own mode, scale (fractional too), position, usable area and layer surfaces, added and removed while it runs and arranged from the user's saved arrangement, the administrator's default or side by side (COMP-002, COMP-015), read again when the files change; wlr-output-management for seeing and arranging the monitors; the pointer crosses shared edges; windows move between outputs and come back onto one when outputs change; shm buffers, xdg-shell, wlr-layer-shell, new windows placed by COMP-004, exclusive zones; title bars it draws for windows that leave their frame to it (xdg-decoration, COMP-003): the title, minimize, maximize or restore and close, from the theme's tokens, a drag on the title moving the window and a double-click maximizing it; click-to-focus and raise, xdg-activation tokens; move (Super+drag, a client's title-bar drag), resize (8 px border, Super+right-drag, a client's border), maximize (a client's request, Super+Up; Super+Down restores), minimize; clipboard and primary selection, input methods (text-input-v3, input-method-v2), fractional scales with viewports, touch, cursor shapes and image cursors, drag-and-drop between clients; screenshots of the output; headless, input comes from the embedding program (the tests); launches the shell and restarts it with backoff (`--shell`), and the input method likewise (`--input-method`, the only client offered input-method-v2); serves the private shell socket (handshake and peer check), sending the shell every window and the focused one as they change and carrying out its activate, minimize and close requests; an activation request without a good token marks its window urgent instead of focusing it; Super+Alt+P gives the panel the keyboard and gets it back to the window when the panel lets go; a client's `wl_shm_pool.resize` to 0 or less, or a subsurface placed relative to itself, is a protocol error for that client (Smithay 0.7.0 would panic, #59) | foreign-toplevel for other clients (#14), XWayland; the switcher's, workspaces' and snapping's requests on the private socket (#30, #31, #32) |
| `stormdesk-shell` | A panel on every output, sized to it and drawn at its scale (fractional too), added and removed with the outputs, with a menu button, window list and HH:MM clock, which follows settingsd's theme, height, edge and window-list keys live. The window list shows the compositor's windows (from its private socket; sample ones with `--demo` and no compositor), one button per app named from its desktop entry, else its window's title; a click focuses, minimizes or lists the app's windows, a middle click starts a new instance, a right click opens a menu over the output (its windows, new window, pin or unpin, close), buttons drag to a new place; pins and order are kept in `window-list.toml`; urgent windows' buttons show the warning colour. With the keyboard (Super+Alt+P) the arrows move along the panel, Enter activates, the menu key opens a button's menu, Esc gives the keyboard back | application menu and Super opening it (#28), calendar (#17), tray (#18), icons on the buttons (#19) |
| `stormdesk-settings` | A window with the page list and the schema's keys and defaults (the same on every page but Displays), read-only; the Displays page arranges the monitors by drag, with mode, refresh rate, scale and primary, applies with a 15 s revert, and saves the arrangement | reading and writing settings through settingsd (#42) |
| `stormdesk-settingsd` | D-Bus `Get`/`Set` and a `Changed` signal, schema validation, admin locks, atomic TOML writes; a user file it rejects is moved aside; the theme's colours for GTK (`gtk-3.0/gtk.css`, `gtk-4.0/gtk.css`) and Qt (`stormdesk/qt-colors.conf`) written at start and on each colour-scheme change, leaving files the user wrote alone; the settings portal backend (`color-scheme`, `accent-color`) | picking up edits to the files while it runs |
| `stormdesk-notifyd` | Accepts, replaces and closes notifications, sanitizes body markup, expires them (5 s by default, never for critical) | popups, actions, icons, history (#35, #36) |
| `stormdesk-model` | Window grouping and click policy, desktop-entry parsing, menu categories and search | desktop-entry lookup on disk, inotify refresh |
| `stormdesk-proto` | Settings schema; shell and compositor message types, framing and socket path | |
| `stormdesk-theme` | Design tokens (light and dark, eight accent presets or a custom accent fitted for contrast, elevation shadows; a WCAG 2.2 AA test over every pair), the generated Slint `Tokens` global and the token-drawn widgets every `.slint` file uses instead of the toolkit's (button, combo box), GTK and Qt colour exports; `assets/icons/stormdesk`: an original icon theme (58 SVG icons, inheriting `hicolor`) and cursor theme (every cursor-shape-v1 name at 24, 32 and 48 px, drawn by `cargo xtask cursors`) | an accent setting (the Appearance page) |
| `stormdesk-platform` | Slint platform on the Rust Wayland client (no C), used by the settings app and the shell's window fallback: windows that ask the compositor for its title bar and draw their own frame and title where it draws none, pointer, touch, keyboard (kbvm), clipboard and primary selection, input methods, fractional scales, cursor shapes, image cursors and cursor themes (`XCURSOR_THEME`, `XCURSOR_SIZE`), drag-and-drop, screen readers (accesskit) | X11 |
| `stormdesk-ext-host` | Manifest parsing and capability grants (library) | the Wasm host (#46, #47) |

`vendor/fontique` is fontique 0.12.0 (Slint's font discovery) with a Linux backend that reads the
font configuration files in Rust instead of through the fontconfig C library; `VENDORED.md` there
says what changed (#65, ADR-0008). `xtask/` holds the dev tasks, `wit/` the extension API, `specs/` the behaviour (the source of truth
for what gets built), `docs/adr/` the decisions and `backlog/` the list the issues were seeded from.

## How it ships

It does not ship yet: there is no package, image, install step or session file (#24).

## Build

No C library's development files are needed. To run on real monitors (`--backend drm`), start the
compositor on a virtual terminal as a user in the `video` and `input` groups (ADR-0012).

The C libraries the compositor's own code replaced are still behind its `c-seat`, `c-devices`,
`c-input` and `c-render` features (`c-libs`: all), to compare with; the full check builds them, for
which it needs the development files of libudev, libinput, libseat and libgbm (Fedora:
`systemd-devel libinput-devel libseat-devel mesa-libgbm-devel`). `c-render` draws with the GPU and
takes clients' GPU buffers; it needs libEGL and libGLESv2 when it runs.

The build is `scripts/build.sh`: it installs the pinned cargo-deny (0.22.3) and runs
`cargo xtask ci`. stormcentral runs it on a fresh build VM (`sc-build scripts/build.sh`).

```
cargo xtask ci            # stubs, names, colours, Slint licence exceptions, fmt, clippy, tests, deny
cargo xtask run-nested    # the panel with sample windows, in a window of your current session
cargo xtask drm-test      # the compositor on a display, in a QEMU guest (needs /dev/kvm; part of ci)
cargo xtask licences      # rewrite the licence list the About views show, after a dependency change
cargo xtask help          # every task
```

## Run

```
stormdesk-compositor --backend drm|headless|nested [--socket NAME] [--size WxH[@SCALE][,…]]
                     [--shell PROGRAM] [--input-method PROGRAM]
    # --backend is required. drm runs on the monitors of the virtual terminal it is started from,
    # through seatd or logind, and takes no --size; nested opens a window per output in the
    # session it is started in. --size defaults to 1920x1080, one output per comma-separated
    # entry (headless-1, headless-2, …), e.g. 1920x1080,7680x4320@2; prints WAYLAND_DISPLAY=<name>
    # (the socket name is chosen automatically without --socket); needs XDG_RUNTIME_DIR.
    # --shell launches PROGRAM with WAYLAND_DISPLAY and STORMDESK_COMPOSITOR_SOCKET set, and
    # restarts it when it exits after 0.5 s, 1 s, 2 s, … up to 10 s (COMP-009);
    # --input-method launches and restarts PROGRAM the same way, and only it may be the
    # input method (COMP-017)
stormdesk-shell [--demo] [--dark] [--window | --about]
    # the panel: a layer-shell surface (bottom edge by default) where the compositor offers
    # wlr-layer-shell, a regular window elsewhere or with --window; --dark holds until
    # settingsd's appearance.color-scheme arrives
stormdesk-settings [--dark]
stormdesk-settingsd       # session bus
stormdesk-notifyd         # session bus
```

`cargo xtask run-nested` shows the panel as a window of the current Wayland session, without the
compositor. The shell and the
settings app need a Wayland session. The daemons, compositor and shell log through
`RUST_LOG`.

## Configuration

settingsd layers, lowest first: the schema default, admin files `/etc/stormdesk/settings.d/*.toml`
(in name order), then `$XDG_CONFIG_HOME/stormdesk/settings.toml` (`~/.config` if unset). An admin
file may list keys in a top-level `locked` array, which ignores user values and refuses `Set`. A bad
admin file stops settingsd. A bad user file is moved aside to `settings.toml.rejected-<seconds>`
with a warning, and settingsd starts from the lower layers, so the next `Set` cannot overwrite it.

The compositor arranges outputs from the user's `$XDG_CONFIG_HOME/stormdesk/displays.toml`, else
the administrator's `/etc/stormdesk/displays.toml`, else side by side in connector order; an
arrangement applies when it names exactly the connected monitors. The file format is in
`specs/compositor.md` (Display arrangements). A file that cannot be read is logged and not used.
The compositor reads both again when they change; the settings app's Displays page writes the
user's (`specs/settings.md`, SET-006).

The schema holds only keys a component applies; the shell applies all four as they change:

| Key | Values | Default | Applied by |
|---|---|---|---|
| `appearance.color-scheme` | `light`, `dark` | `light` | the panel's theme; settingsd's GTK and Qt colour files and the settings portal |
| `panel.height` | 24–64 | `40` | the panel's height (its width on a left or right edge) and exclusive zone |
| `panel.edge` | `bottom`, `top`, `left`, `right` | `bottom` | the layer-shell panel's edge; left and right lay the panel out top to bottom |
| `window-list.all-workspaces` | boolean | `false` | the window list |

## Interfaces

No network ports. On the session bus:

| Bus name and interface | Object path | Members |
|---|---|---|
| `org.stormdesk.Settings1` | `/org/stormdesk/Settings1` | `Get(id) → value`, `Set(id, value)`, signal `Changed(id, value)` after each stored `Set`; values are strings |
| `org.stormdesk.Settings1`, interface `org.freedesktop.impl.portal.Settings` | `/org/freedesktop/portal/desktop` | `Read`, `ReadAll`, signal `SettingChanged`: `org.freedesktop.appearance` `color-scheme` (1 dark, 2 light) and `accent-color`; the portal finds it through `data/portal/stormdesk.portal` and `stormdesk-portals.conf` |
| `org.freedesktop.Notifications` | `/org/freedesktop/Notifications` | `Notify`, `CloseNotification`, `GetCapabilities` (`body`, `body-markup`, `body-hyperlinks`), `GetServerInformation`; signal `NotificationClosed` (reason 1 expired, 3 closed) |

The compositor serves a private Unix socket at `$XDG_RUNTIME_DIR/stormdesk/compositor.sock`
(ADR-0006): length-prefixed postcard frames from `stormdesk-proto::ipc`, a `Hello`/`Welcome`
version handshake, and only processes the compositor launched, as its own user, are let in.

## Tests

`cargo test --workspace` includes the headless compositor harness
(`crates/stormdesk-compositor/tests/headless.rs`): real Wayland clients connect to the headless
compositor over a socket pair, and the tests check placement (COMP-004-a), exclusive zones and
what the clients drew. `crates/stormdesk-compositor/tests/window_management.rs` feeds the
compositor pointer and keyboard input and checks focus, stacking, activation tokens, move, resize,
maximize (COMP-010-a) and minimize (COMP-005..008), and kills the launched shell with windows
open (COMP-009-a). The shell's layer-shell panel is tested the same way
(`crates/stormdesk-shell/tests/layer_shell.rs`), including settings applied live; the private
socket in `crates/stormdesk-compositor/tests/ipc.rs` and `crates/stormdesk-shell/tests/compositor_link.rs`.
D-Bus tests (settingsd, notifyd, the shell's settings follower) run over a socket pair, without a
session bus. The platform's Wayland test (`crates/stormdesk-platform/tests/wayland.rs`) drives a
Slint window through every input path and saves screenshots of its steps when `STORMDESK_SHOTS`
names a directory. Spike reports are in `docs/spikes/`.

## Rules

Read [CLAUDE.md](CLAUDE.md) before contributing. The short version: build from `specs/`, never from
another project's source; no third-party trademarks; MIT for everything we write.
