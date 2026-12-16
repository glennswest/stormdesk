# Changelog

## [Unreleased]

### 2026-12-16 (docs refresh)
- **docs:** README states what each crate does today, how it ships (it does not yet), the
  command lines, settings keys and defaults, and the D-Bus interfaces; CLAUDE.md, PLAN.md and
  ADR-0005 no longer describe a PR gate or CI that does not exist. Gaps filed: #54–#58.

### 2026-12-16 (desktop-entry locales)
- **fix:** localized desktop-entry keys follow the Desktop Entry Specification's matching order:
  the locale's encoding is dropped and `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`,
  `lang` are tried before the plain key, so `de_DE.UTF-8` finds `Name[de_DE]` (#52, finding
  5de40de5ecbf). `C`/`POSIX` use the plain key.

### 2026-12-16 (settingsd review findings)
- **fix:** an admin file's `locked` must be an array of known setting keys; anything else rejects
  the file, and an admin file that does not load stops settingsd instead of being skipped, so a
  broken lock never fails open (#50, finding 0c630255b8be, SET-005). A user file cannot lock keys.
- **fix:** `Set` changes the live store only after the user file is written: a temporary file in
  the same directory, synced, renamed over `settings.toml`, directory synced; a failed write
  leaves value and file unchanged (#51, finding 5fc251858667, SET-003).

### 2026-12-16
- **feat:** headless compositor and test harness (#5, COMP-001): `stormdesk-compositor` is a library
  plus binary; `State` holds the compositor, shm, output, seat, xdg-shell and wlr-layer-shell
  globals, places new toplevels by COMP-004 within the area layer exclusive zones leave, and arranges
  layer surfaces. `headless::Headless` runs it with one virtual output, over a listening socket or a
  socket pair, with `run_until` for tests. `stormdesk-compositor --backend headless` runs it.
- **feat:** the shell's panel as a wlr-layer-shell surface (#3, PANEL-001): own Slint platform with
  the software renderer, bottom edge, 40 px, exclusive zone, pointer input. The shell falls back to
  a regular window without layer-shell or with `--window`. Report: docs/spikes/0001.
- **feat:** in-compositor Slint fallback (#4): `slint_surface::FallbackPanel` renders the shell's
  panel source into a `MemoryRenderBuffer` and routes pointer input. Report: docs/spikes/0002.
- **feat:** xtask (#1): `ci` runs the stub sweep, name and colour checks, the Slint exception
  check, rustfmt, clippy, tests and cargo-deny, all `--locked`, and fails when cargo-deny is
  missing; `check-stubs`, `check-deny-slint` and `help` tasks; `run-nested` shows the panel in a
  window until the nested backend (#6). `scripts/build.sh` installs cargo-deny 0.22.3 and runs it.
- **feat:** cargo-deny policy (#2, ADR-0008): Slint GPL-3.0-only exceptions per crate, matched to
  the graph and checked to grant GPL only to Slint; Slint without `system-tray`; Linux targets;
  chrono advisory ignored with its reason; duplicates allowed.
- **fix:** the build compiles on the build VM: Smithay's DRM/udev/libinput/libseat/gbm features,
  which no code used and whose system libraries the VM lacks, wait for #6.
- **fix:** zero warnings: `warnings = "deny"` in every crate's lints; clippy findings in the model,
  notifyd and settingsd fixed; generated Slint code exempt from restriction lints; tree formatted.
- **chore:** compositor `--backend` offers only what exists (headless); the stub message is gone.
