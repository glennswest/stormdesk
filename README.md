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

The build is `scripts/build.sh`: it installs the pinned cargo-deny and runs `cargo xtask ci`.
stormcentral runs it on a fresh build VM (`sc-build scripts/build.sh`).

```
cargo xtask ci            # stubs, names, colours, Slint licence exceptions, fmt, clippy, tests, deny
cargo xtask run-nested    # the panel with sample windows, in a window of your current session
cargo xtask help          # every task
```

## Run

```
stormdesk-compositor --backend headless [--socket NAME] [--size WxH]
    # a compositor with one virtual output and no rendering; prints WAYLAND_DISPLAY=<name>
stormdesk-shell [--demo] [--dark] [--window]
    # the panel: a layer-shell surface on the bottom edge where the compositor offers
    # wlr-layer-shell, a regular window elsewhere or with --window
```

The compositor's winit and DRM/KMS backends are #6. Until then `run-nested` shows the panel as a
window rather than inside a nested compositor.

## Tests

`cargo test --workspace` includes the headless compositor harness
(`crates/stormdesk-compositor/tests/headless.rs`): real Wayland clients connect to the headless
compositor over a socket pair, and the tests check placement (COMP-004-a), exclusive zones and
what the clients drew. The shell's layer-shell panel is tested the same way
(`crates/stormdesk-shell/tests/layer_shell.rs`). Spike reports are in `docs/spikes/`.

## Rules

Read [CLAUDE.md](CLAUDE.md) before contributing. The short version: build from `specs/`, never from
another project's source; no third-party trademarks; MIT for everything we write.
