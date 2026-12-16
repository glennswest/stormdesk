# ADR-0002: Slint for UI, behind a toolkit-agnostic model

Status: Accepted, with a licence gate before M2

## Context
We want a Rust-native, declarative toolkit with good rendering, accessibility and a designer-friendly
language. Candidates: Slint, iced.

Slint licensing (verify current text before the gate):
- GPL-3.0-only — free for open-source software, including embedded. Our own files can remain MIT;
  combined binaries are distributed under GPLv3 terms.
- Royalty-free licence — proprietary desktop, mobile and web *applications*; requires attribution
  (AboutSlint widget or public badge); **embedded systems excluded**.
- Commercial licence — proprietary use including embedded.

Open questions: whether a desktop shell shipped as part of an OS image is an "application" under the
royalty-free terms, and whether kiosk/appliance deployments of StormCOS count as embedded.

iced is MIT, used in production by another Rust desktop, less designer-oriented.

## Decision
- Use Slint for `stormdesk-shell` and `stormdesk-settings`.
- Distribute stormdesk binaries as open source under Slint's GPL-3.0-only option. Source we write
  stays MIT.
- All logic lives in `stormdesk-model` with no toolkit dependency. View crates are thin.
- **Gate before M2:** confirm licence position with SixtyFPS for (a) proprietary downstream forks,
  (b) appliance/embedded StormCOS deployments. If unacceptable, switch view layer to iced; the model
  and proto are unaffected.

## Consequences
- A toolkit swap costs the view layer only (estimated 20–30% of shell code).
- CI's cargo-deny allowlist includes the Slint licence expression explicitly (ADR-0008).
- The compositor also links Slint, for the in-compositor fallback path (docs/spikes/0002), so its
  binary is distributed under the same GPL-3.0-only option.
