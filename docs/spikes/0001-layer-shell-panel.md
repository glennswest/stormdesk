# Spike #3: Slint panel as a wlr-layer-shell surface

Spec: PANEL-001. Code: `crates/stormdesk-shell/src/layer.rs`. Test:
`crates/stormdesk-shell/tests/layer_shell.rs`.

## Question
Slint has no layer-shell backend. Can the shell's Slint panel be a wlr-layer-shell surface, so the
compositor places it like any layer client (PLAN §6, first risk)?

## What was built
The shell installs its own Slint platform. Slint's software renderer draws the panel into a
`MinimalSoftwareWindow`; each new frame is copied into a wl_shm ARGB8888 buffer on a layer surface
(smithay-client-toolkit) on the Top layer, anchored bottom, left and right, 40 px tall
(`stormdesk-theme`'s panel height), with a 40 px exclusive zone. Pointer events from the
compositor are turned into Slint window events (`slint_event`). The loop is calloop: Wayland events,
then Slint timers and animations, then a redraw when Slint has one.

`stormdesk-shell` uses this path when the compositor offers wlr-layer-shell and falls back to a
regular window otherwise or with `--window`.

## Result
The integration test runs the shell's panel against the headless compositor (#5) and checks what
the compositor received: a layer surface in namespace `stormdesk-panel`, geometry (0, 1040,
1920×40) on a 1920×1080 output, exclusive zone 40, usable area 1920×1040, and a frame whose
background pixel is the theme's surface-1 (light and dark). It passed on the build VM with the
batch build of 2026-12-16.

## Decision
This is the shell's primary path for its panel. Not covered by the spike, and part of the issues
that own them: output scale (COMP-002, #7), keyboard input (PANEL-009, #23), popups as layer
overlays (PANEL-008, #17), frame callbacks for pacing.
