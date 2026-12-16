# Spike #4: Slint renderer inside the compositor (fallback path)

Spec: COMP-009. Code: `crates/stormdesk-compositor/src/slint_surface.rs`.

## Question
If a shell surface cannot be a layer-shell client on some target, can the compositor draw it
itself from the same `.slint` source (PLAN §6, first risk's fallback)?

## What was built
The compositor's build script compiles the shell's own `ui/shell.slint` with the theme tokens.
`FallbackPanel` installs a per-thread Slint platform whose window adapters are
`MinimalSoftwareWindow`s (several surfaces per thread), renders with Slint's software renderer, and
writes each frame into a Smithay `MemoryRenderBuffer` (ABGR8888), the buffer type the compositor's
renderers place on an output. `FallbackPanel::pointer` routes pointer input to the component.

## Result
Unit tests render the panel at 1280×40 and read back the theme's surface-1 background (light and
dark), check that an unchanged panel is not redrawn, host two panels on one thread, and click the
menu button through `pointer`, which reaches the component's `menu-clicked` callback. They passed
on the build VM with the batch build of 2026-12-16.

## Decision
The fallback works and stays in the compositor. The layer-shell client (#3) is the primary path, so
nothing places a `FallbackPanel` on an output yet; doing so needs a renderer, which arrives with
the winit and DRM/KMS backends (#6). Under ADR-0002 the compositor binary now links Slint, so it is
distributed under Slint's GPL-3.0-only option like the shell.
