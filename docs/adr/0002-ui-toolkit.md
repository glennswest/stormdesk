# ADR-0002: Slint for UI, behind a toolkit-agnostic model

Status: Accepted; licence decided 2026-12-23 (#84), replacing GPL-3.0-only

## Context
We want a Rust-native, declarative toolkit with good rendering, accessibility and a designer-friendly
language. Candidates: Slint, iced.

Slint 1.19.1, the version we pin, offers three licences: GPL-3.0-only, the Slint Royalty-free
Desktop, Mobile, and Web Applications License 2.0 (`LicenseRef-Slint-Royalty-free-2.0`), and a
commercial one. We first took GPL-3.0-only, which puts every binary that links Slint under the GPL.
The owner wants stormdesk to be MIT, binaries included (2026-12-23: "use the royalty-free one so we
can do MIT").

What the royalty-free licence says, quoted from the text shipped in the `slint` 1.19.1 crate
(`LICENSES/LicenseRef-Slint-Royalty-free-2.0.md`):

- What it covers: "use, reproduce, make available, modify, display, perform, distribute the Software
  as part of a Desktop, Mobile, or Web Application". "A **Desktop Application** is a computer program
  that is designed to run on a general-purpose computer (PC or notebook), typically installed and
  executed locally on the computer's operating system."
- Attribution, one of: "(a) Display the `AboutSlint` widget in an "About" screen or dialog that is
  accessible from the top level menu of the Application. In the absence of such a screen or dialog,
  display the widget in the "Splash Screen" of the Application." or "(b) Display the Slint
  attribution badge on a public webpage, preferably where the binaries of your Application can be
  downloaded from, in such a way that it can be easily found by any visitor to that page."
- What it excludes:
  - "The License does not permit to distribute or make the Software publicly available alone and
    without integration into an Application."
  - "The License does not permit the use of the Software within Embedded Systems. An **Embedded
    System** is a computer system designed to perform a specific task within a larger mechanical or
    electrical system."
  - "The License does not permit the distribution of Application that exposes the APIs, in part or in
    total, of the Software."
  - "You may not remove or alter any license notices (including copyright notices, disclaimers of
    warranty, or limitations of liability) contained within the source code form of the Software."

iced is MIT, used in production by another Rust desktop, less designer-oriented.

## Decision
- Use Slint for stormdesk's programs with a UI, and in the compositor for title bars and the
  fallback panel (docs/spikes/0002).
- Use it under the royalty-free licence. Everything we write, source and binaries, is MIT.
- Attribution is (a): the `AboutSlint` widget in the About view, which the shell opens from the
  panel's menu button (MENU-012) and the settings app has as a page (SET-007). The compositor has no
  menu of its own; it is part of the same desktop, whose top-level menu is the panel's. A new program
  with a Slint UI gets the About view too.
- We do not ship Slint by itself, and nothing we ship exposes its API: extensions (ADR-0004) get
  stormdesk's own interfaces, never Slint's.
- All logic lives in `stormdesk-model` with no toolkit dependency. View crates are thin.

## Consequences
- `deny.toml` allows the Slint crates only `LicenseRef-Slint-Royalty-free-2.0`, and nothing the GPL
  (ADR-0008).
- A build for an embedded system, as the licence defines it, may not contain a Slint UI. Where an
  appliance or kiosk might be one, ask SixtyFPS first, or take their commercial licence.
- A desktop shell shipped with an operating system is taken to be a Desktop Application: programs
  for a general-purpose computer, installed as packages. The text does not name the case.
- Somebody who changes stormdesk and ships it takes on the same conditions for the Slint in it.
- A toolkit swap costs the view layer only (estimated 20–30% of shell code).
