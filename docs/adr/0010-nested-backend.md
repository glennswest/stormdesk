# ADR-0010: The nested backend is a Rust Wayland client drawing in software

Status: Accepted

## Context
ADR-0003 names winit for running the compositor nested, inside another session. Smithay's winit
backend renders with EGL and OpenGL ES through `wayland-egl`, and winit itself can load the C
Wayland and X11 client libraries. ADR-0009 and #65 took the C Wayland client out of the apps, and
`deny.toml` bans the `wayland-sys` features (`client`, `egl`, `dlopen`) that this would need.

## Decision
- The nested backend (`stormdesk-compositor::nested`, `--backend nested`) is a client of the host
  compositor on the Rust Wayland client (`wayland-client`, `smithay-client-toolkit`), as the apps
  are. Each output is an xdg-shell window on the host.
- Its frames are the output as the compositor composites it for screenshots (COMP-001), copied
  into wl_shm buffers: no GPU, EGL or C libraries. A frame is sent only when the output changed
  and the host has shown the last one; clients get their frame callbacks at most at 60 Hz.
- The host's pointer, wheel and keyboard on a window are the compositor's input on that output.
  The cursor follows the client's named cursor through the host's cursor-shape protocol.
- winit is not used. This replaces ADR-0003's "winit (nested dev)"; the DRM/KMS and headless
  backends stand as ADR-0003 says.

## Consequences
- Running nested needs nothing but a Wayland session; the build needs no new system libraries.
- Software composition costs CPU in proportion to the output's size, which is fine for development
  and tests and not meant for daily use; the DRM/KMS backend is where a GPU renderer belongs.
- A cursor a client draws itself shows as the host's default arrow while nested.
