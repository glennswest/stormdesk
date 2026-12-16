# stormdesk

A Rust-first, traditional-layout desktop environment for Linux.

- **Compositor:** Wayland, built on Smithay
- **Shell and apps:** Slint UI over a toolkit-agnostic Rust model
- **Services:** Rust daemons over D-Bus (zbus)
- **Extensions:** Wasm components (wasmtime), capability-scoped
- **License:** MIT (see `LICENSE`; third-party licences enforced by `deny.toml`)

Status: pre-alpha. See [PLAN.md](PLAN.md) for phases and milestones.

## Layout

```
crates/
  stormdesk-proto        IPC types between compositor, shell and daemons
  stormdesk-model        toolkit-agnostic shell logic (window groups, menu index, search, workspaces)
  stormdesk-theme        design tokens + Slint style + GTK/Qt colour export
  stormdesk-compositor   Wayland compositor and window manager (Smithay)
  stormdesk-shell        panel, menu, window list, switcher, notifications UI (Slint)
  stormdesk-settings     settings application (Slint)
  stormdesk-settingsd    settings store daemon (D-Bus)
  stormdesk-notifyd      org.freedesktop.Notifications daemon
  stormdesk-session      session manager
  stormdesk-ext-host     Wasm extension host
xtask/                   dev tooling: run nested, CI, packaging
wit/                     extension API (WIT)
specs/                   behavioural specs — the source of truth for what gets built
docs/adr/                architecture decision records
backlog/                 epics and tasks, importable as GitHub issues
```

## Build

System packages (Debian/Ubuntu names):

```
libudev-dev libinput-dev libseat-dev libgbm-dev libxkbcommon-dev libwayland-dev
libdrm-dev libegl-dev libdbus-1-dev libfontconfig-dev
```

```
cargo xtask ci            # fmt, clippy, tests, deny, name check
cargo xtask run-nested    # compositor in a window on your current session, shell inside it
```

## Rules

Read [CLAUDE.md](CLAUDE.md) before contributing. The short version: build from `specs/`, never from
another project's source; no third-party trademarks; MIT for everything we write.
