# ADR-0008: Dependency policy enforced by cargo-deny

Status: Accepted

## Context
Goal 3 of PLAN.md (sovereign) asks for a cargo-deny-enforced licence allowlist. ADR-0002 adds Slint
under its royalty-free licence, and ADR-0007 adds MPL-2.0 for Servo. Slint, winit and Smithay bring
a large dependency graph with overlapping crates in different versions, and some advisories that are
not ours to fix.

## Decision
`deny.toml` is the policy and `cargo xtask ci` runs `cargo deny --locked check` on every build
(`scripts/build.sh` installs the pinned cargo-deny on the build VM). It states:

- **Licences.** A fixed allowlist of permissive licences plus MPL-2.0 (ADR-0007) and OFL-1.1 (fonts).
  The list is policy, not an inventory: a licence on it that no dependency uses today is not a
  warning (`unused-allowed-license = "allow"`).
- **Slint (ADR-0002).** Every Slint crate offers `GPL-3.0-only OR LicenseRef-Slint-…`; each one we
  use gets its own exception allowing LicenseRef-Slint-Royalty-free-2.0. An exception that matches no crate fails
  (`unused-license-exception = "deny"`), and `cargo xtask check-deny-slint` fails an exception
  that names a crate without Slint's licence choice or allows anything else. No
  dependency may be used under the GPL. `cargo xtask licences` writes the list of what we link, with
  the licence of each, that the About views show; `ci` fails when it is out of date.
- **Slint features.** The workspace enables Slint's defaults except `system-tray`, which makes a
  process a tray item and brings an Unlicense crate. The shell hosts the tray (PANEL-004); it is
  not an item. The winit backend goes when `stormdesk-platform` replaces it (ADR-0009).
- **What is checked.** The graph we build and ship. The compositor's C-library features (ADR-0012)
  are off in it and the libraries' bindings banned; `cargo xtask ci` checks the licences, advisories
  and sources with every feature on as well.
- **Targets.** The graph is checked for the Linux targets we ship (x86_64, aarch64).
- **Advisories.** Vulnerabilities, unmaintained crates and yanked versions fail. An advisory is
  ignored only with a `reason` naming why it cannot be fixed here; today one: chrono is
  unmaintained (RUSTSEC-2026-0543, no vulnerability) and Slint's core depends on it.
- **Duplicates.** Allowed: Slint, winit and Smithay pin their own versions of shared crates
  (calloop, the Wayland client toolkit, bitflags) and we cannot unify them. Bans, sources and
  wildcards still fail.
- **Vendored patches (#65).** A dependency we must change lives in `vendor/<crate>` with a
  `VENDORED.md` saying what differs from the published crate, why, and the issue that reviews it
  against upstream. It is patched in with `[patch.crates-io]` and keeps its own licence. Today two:
  fontique, whose Linux backend reads the font configuration in Rust instead of through the
  fontconfig C library. `yeslogic-fontconfig-sys` is banned so the C binding cannot come back
  through another crate; and xkbcommon, not a changed copy but a crate of ours under that name, with
  the API Smithay uses, in Rust on kbvm (#83). The name check skips upstream's files there but checks the ones we add.

## Consequences
- A new dependency with a licence off the list, an unneeded exception, or a new advisory fails the
  build until it is decided here.
- An ignored advisory is revisited when its reason stops holding (Slint dropping chrono).
- A vendored patch is dropped when upstream covers it (#66 for fontique).
