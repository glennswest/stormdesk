# stormdesk

A Rust-first, traditional-layout desktop environment for Linux.

- **Compositor:** Wayland, built on Smithay
- **Shell and apps:** Slint UI over a toolkit-agnostic Rust model
- **Services:** Rust daemons over D-Bus (zbus)
- **Extensions:** Wasm components (wasmtime), capability-scoped
- **License:** MIT (see `LICENSE`; third-party licences enforced by `deny.toml`)

Status: pre-alpha, version 0.1.0. It is not yet a desktop you can log into: the compositor has only
a headless backend, and `stormdesk-session` does not start a working session (#54). The list above
is the design; what the code does today is below. See [PLAN.md](PLAN.md) for phases.

## What works today

| Crate | Today | Not built yet |
|---|---|---|
| `stormdesk-compositor` | Headless only: one virtual output, shm buffers, xdg-shell, wlr-layer-shell, new windows placed by COMP-004, exclusive zones | winit and DRM/KMS (#6), input, focus, move/resize, shell supervision (#12), XWayland |
| `stormdesk-shell` | A 40 px panel with a menu button, window list and HH:MM clock; the list is empty unless `--demo` | real windows (#14), menu (#28), calendar (#17), tray (#18) |
| `stormdesk-settings` | A window with the page list and the schema's keys and defaults (the same on every page); read-only | reading and writing through settingsd (#42) |
| `stormdesk-settingsd` | D-Bus `Get`/`Set`, schema validation, admin locks, atomic TOML writes | change signals (#41); no component reads it (#56) |
| `stormdesk-notifyd` | Accepts, replaces and closes notifications, sanitizes body markup, keeps 200 in memory | popups, actions, expiry, stored history (#35, #36, #55) |
| `stormdesk-session` | Starts settingsd, compositor and notifyd with the session variables | a usable session (#54), logout, autostart, systemd units (#24, #25) |
| `stormdesk-model` | Window grouping and click policy, desktop-entry parsing, menu categories and search | desktop-entry lookup on disk, inotify refresh |
| `stormdesk-proto` | Settings schema; shell and compositor message types and framing | the socket that carries them (#58) |
| `stormdesk-theme` | Design tokens, the generated Slint `Tokens` global, GTK colour definitions (no component writes them out) | Qt export, icons, cursors (#39, #40) |
| `stormdesk-ext-host` | Manifest parsing and capability grants (library) | the Wasm host (#46, #47) |

`xtask/` holds the dev tasks, `wit/` the extension API, `specs/` the behaviour (the source of truth
for what gets built), `docs/adr/` the decisions and `backlog/` the list the issues were seeded from.

## How it ships

It does not ship yet: there is no package, image or install step. `data/stormdesk.desktop` is the
session file (`Exec=stormdesk-session`); nothing installs it.

## Build

The build is `scripts/build.sh`: it installs the pinned cargo-deny (0.22.3) and runs
`cargo xtask ci`. stormcentral runs it on a fresh build VM (`sc-build scripts/build.sh`).

```
cargo xtask ci            # stubs, names, colours, Slint licence exceptions, fmt, clippy, tests, deny
cargo xtask run-nested    # the panel with sample windows, in a window of your current session
cargo xtask help          # every task
```

## Run

```
stormdesk-compositor --backend headless [--socket NAME] [--size WxH]
    # --backend is required; --size defaults to 1920x1080; prints WAYLAND_DISPLAY=<name>
    # (the socket name is chosen automatically without --socket)
stormdesk-shell [--demo] [--dark] [--window]
    # the panel: a layer-shell surface on the bottom edge where the compositor offers
    # wlr-layer-shell, a regular window elsewhere or with --window
stormdesk-settings [--dark]
stormdesk-settingsd       # session bus
stormdesk-notifyd         # session bus
```

The compositor's winit and DRM/KMS backends are #6. Until then `run-nested` shows the panel as a
window rather than inside a nested compositor. The daemons, compositor and shell log through
`RUST_LOG`.

## Configuration

settingsd layers, lowest first: the schema default, admin files `/etc/stormdesk/settings.d/*.toml`
(in name order), then `$XDG_CONFIG_HOME/stormdesk/settings.toml` (`~/.config` if unset). An admin
file may list keys in a top-level `locked` array, which ignores user values and refuses `Set`. A bad
admin file stops settingsd; a bad user file is ignored with a warning, and the next `Set` overwrites
it (#57).

| Key | Values | Default |
|---|---|---|
| `appearance.color-scheme` | `light`, `dark` | `light` |
| `appearance.reduce-motion` | boolean | `false` |
| `panel.height` | 24–64 | `40` |
| `panel.edge` | `bottom`, `top`, `left`, `right` | `bottom` |
| `workspaces.count` | 1–16 | `4` |
| `window-list.all-workspaces` | boolean | `false` |
| `notifications.do-not-disturb` | boolean | `false` |

Changing a key has no visible effect yet (#56).

## Interfaces

No network ports. On the session bus:

| Bus name and interface | Object path | Members |
|---|---|---|
| `org.stormdesk.Settings1` | `/org/stormdesk/Settings1` | `Get(id) → value`, `Set(id, value)`; values are strings |
| `org.freedesktop.Notifications` | `/org/freedesktop/Notifications` | `Notify`, `CloseNotification`, `GetCapabilities`, `GetServerInformation`; signals `NotificationClosed` (reason 3 only), `ActionInvoked` (never emitted) |

## Tests

`cargo test --workspace` includes the headless compositor harness
(`crates/stormdesk-compositor/tests/headless.rs`): real Wayland clients connect to the headless
compositor over a socket pair, and the tests check placement (COMP-004-a), exclusive zones and
what the clients drew. The shell's layer-shell panel is tested the same way
(`crates/stormdesk-shell/tests/layer_shell.rs`). Spike reports are in `docs/spikes/`.

## Rules

Read [CLAUDE.md](CLAUDE.md) before contributing. The short version: build from `specs/`, never from
another project's source; no third-party trademarks; MIT for everything we write.
