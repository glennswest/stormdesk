# ADR-0008: Dependency policy enforced by cargo-deny

Status: Accepted

## Context
Goal 3 of PLAN.md (sovereign) asks for a cargo-deny-enforced licence allowlist. ADR-0002 adds Slint
under its GPL-3.0-only option, and ADR-0007 adds MPL-2.0 for Servo. Slint, winit and Smithay bring
a large dependency graph with overlapping crates in different versions, and some advisories that are
not ours to fix.

## Decision
`deny.toml` is the policy and `cargo xtask ci` runs `cargo deny --locked check` on every build
(`scripts/build.sh` installs the pinned cargo-deny on the build VM). It states:

- **Licences.** A fixed allowlist of permissive licences plus MPL-2.0 (ADR-0007) and OFL-1.1 (fonts).
  The list is policy, not an inventory: a licence on it that no dependency uses today is not a
  warning (`unused-allowed-license = "allow"`).
- **Slint (ADR-0002).** Every Slint crate offers `GPL-3.0-only OR LicenseRef-Slint-…`; each one we
  use gets its own exception allowing GPL-3.0-only. An exception that matches no crate fails
  (`unused-license-exception = "deny"`), and `cargo xtask check-deny-slint` fails an exception
  that names a crate without Slint's licence choice or allows anything but GPL-3.0-only. GPL can
  only be granted to Slint, crate by crate.
- **Slint features.** The workspace enables Slint's defaults except `system-tray`, which makes a
  process a tray item and brings an Unlicense crate. The shell hosts the tray (PANEL-004); it is
  not an item.
- **Targets.** The graph is checked for the Linux targets we ship (x86_64, aarch64).
- **Advisories.** Vulnerabilities, unmaintained crates and yanked versions fail. An advisory is
  ignored only with a `reason` naming why it cannot be fixed here; today one: chrono is
  unmaintained (RUSTSEC-2026-0543, no vulnerability) and Slint's core depends on it.
- **Duplicates.** Allowed: Slint, winit and Smithay pin their own versions of shared crates
  (calloop, the Wayland client toolkit, bitflags) and we cannot unify them. Bans, sources and
  wildcards still fail.

## Consequences
- A new dependency with a licence off the list, an unneeded GPL grant, or a new advisory fails the
  build until it is decided here.
- An ignored advisory is revisited when its reason stops holding (Slint dropping chrono).
