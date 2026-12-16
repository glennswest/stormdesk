# Compositor — Spec

Prefix: COMP · Phase: M1–M2

## Purpose
Display windows, route input, and enforce window-management policy for a traditional desktop.

## Standards
- Wayland core; xdg-shell (stable); wlr-layer-shell-unstable-v1; xdg-decoration-unstable-v1;
  ext-foreign-toplevel-list-v1; wlr-foreign-toplevel-management-unstable-v1; ext-session-lock-v1;
  ext-idle-notify-v1; ext-image-copy-capture-v1; xdg-activation-v1; fractional-scale-v1;
  cursor-shape-v1; viewporter; linux-dmabuf-v1; presentation-time.
- XWayland for X11 clients.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| COMP-001 | MUST | M1 | Run nested (winit), on bare metal (DRM/KMS via libseat), and headless (tests). |
| COMP-002 | MUST | M1 | Multiple outputs with independent mode, scale (incl. fractional) and position; hotplug without restart. |
| COMP-003 | MUST | M1 | Server-side decorations by default: title, minimize, maximize, close, drawn from theme tokens. Honour client-side when the client requests it. |
| COMP-004 | MUST | M1 | New windows open centred on the output under the pointer, cascaded by 32 logical px if the spot is taken, never off-screen. |
| COMP-005 | MUST | M1 | Click-to-focus; focused window raised. Focus never moves to a window the user did not act on, except via xdg-activation tokens. |
| COMP-006 | MUST | M1 | Move with title-bar drag or Super+drag; resize from 8 px borders or Super+right-drag. |
| COMP-007 | MUST | M1 | Maximize via title double-click, button, or Super+Up; restore restores previous geometry. |
| COMP-008 | MUST | M1 | Minimize hides the window; restorable from the window list. |
| COMP-009 | MUST | M1 | Launch and supervise the shell; restart it on exit with backoff 0.5 s, 1 s, 2 s, max 10 s. |
| COMP-010 | MUST | M1 | Layer-shell surfaces reserve exclusive zones; maximized windows respect them. |
| COMP-011 | MUST | M1 | Expose toplevels via foreign-toplevel protocols to the privileged shell client only. |
| COMP-012 | MUST | M1 | XWayland started lazily on first X11 client. |
| COMP-013 | SHOULD | M2 | Open/close/minimize animations ≤ 200 ms, disabled when the reduce-motion setting is on. |
| COMP-014 | MUST | M2 | Keyboard shortcuts configurable through settingsd; defaults in `settings.md`. |

## Acceptance tests
**COMP-004-a** — Given an empty output, when a client maps a 800×600 window, then it is centred on the
output under the pointer.
**COMP-009-a** — Given a running session with two client windows, when the shell process is killed,
then a new shell appears within 2 s and both windows remain mapped with unchanged geometry.
**COMP-010-a** — Given a 40 px bottom panel with exclusive zone, when a window is maximized, then its
height equals output height minus 40 logical px.
