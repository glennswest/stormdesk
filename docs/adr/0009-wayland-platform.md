# ADR-0009: stormdesk's windows on the Rust Wayland client (stormdesk-platform)

Status: Accepted

## Context
#65 (government profile) asks that no C library sit under Slint in the shipped graph. Slint's winit
backend links libwayland-client: winit, its software presenter and its GL setup all switch the Rust
Wayland client to its C-library mode (`wayland-sys`) so they can share raw display pointers. No
upstream setting turns that off.

## Decision
- We keep Slint's winit backend, with its C, while we write a Rust replacement:
  `stormdesk-platform`, a Slint platform of our own. The settings app and the shell's
  regular-window panel switch to it once it does everything they use winit for. That includes
  screen readers, which Slint connects only inside winit. At the switch, the workspace drops
  Slint's `backend-winit`, `renderer-femtovg` and `accessibility` features, and `deny.toml` bans
  `wayland-sys`.
- `stormdesk-platform` makes each window an xdg-shell toplevel, drawn by Slint's software renderer
  into wl_shm buffers. It speaks Wayland through `wayland-client` in its Rust mode and
  smithay-client-toolkit (without its xkbcommon feature). It reads keyboards with kbvm, a Rust XKB
  implementation (MIT OR Apache-2.0), from the keymap the compositor sends.
- It depends on `i-slint-core` at the exact version `slint` pins, for the window adapter hooks Slint
  keeps out of its public API (under the same royalty-free licence as Slint, ADR-0002; cursor changes, input methods, native drags, touch). A Slint upgrade upgrades both together.
- The switch is done (#65): the apps install the platform before their windows. `deny.toml` bans
  the wayland-sys features that load or link the C client (`client`, `cursor`, `egl`, `dlopen`)
  rather than the crate, which the Rust client still names; its `server` feature is the
  compositor's DRM/KMS backend's to decide (#6).

## Consequences
- After the switch, stormdesk's windows need a Wayland compositor. There is no X11 path.
- Slint popups draw inside their window, as Slint does when a platform makes no child windows.
- Where the compositor draws no decorations (ours draws none), a window draws its frame with the
  client toolkit's fallback frame, with the title drawn over its title bar by Slint (#77).
- Where the compositor has no cursor-shape-v1, named cursors come from the user's cursor theme,
  read in Rust (#76).
- A Slint upgrade that changes the adapter hooks fails to compile here first, not at run time.
