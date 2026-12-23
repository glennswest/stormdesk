# ADR-0003: Smithay-based compositor owns window policy

Status: Accepted

## Decision
- `stormdesk-compositor` is built on Smithay (MIT), with backends: nested (ADR-0010 replaces winit), DRM/KMS + GBM +
  input devices and the seat in Rust (bare metal, ADR-0011, ADR-0012), headless (tests).
- The compositor owns placement, focus, stacking, snapping, workspaces, hot corners and animations.
- The shell runs as a separate privileged client. Standard protocols first: xdg-shell,
  wlr-layer-shell, ext-foreign-toplevel-list + wlr-foreign-toplevel-management, ext-session-lock,
  ext-idle-notify, ext-image-copy-capture (thumbnails), xdg-activation, fractional-scale,
  cursor-shape. Anything not covered goes through `stormdesk-proto`.
- XWayland for legacy X11 apps.
- If the shell crashes, the compositor restarts it with backoff; client windows are unaffected.

## Consequences
- Shell crashes are survivable. The shell can be developed and restarted without a logout.
- `unsafe` permitted only in `stormdesk-compositor::backend` FFI edges, each block commented.
