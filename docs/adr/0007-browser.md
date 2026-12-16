# ADR-0007: Servo for internal web content; own browser later in a separate repo

Status: Accepted

## Decision
- Ship a mainstream browser as the default until our own passes a compatibility bar.
- Use Servo (MPL-2.0, Rust) embedded for internal HTML surfaces: help viewer, web desklets, captive
  portal login.
- Build `stormbrowse` (Servo engine + Slint UI + stormdesk-theme) in Phase 5 in its own repository
  (ADR-0001). It becomes the default when it passes its compatibility suite.

## Consequences
- No browser-engine roadmap controlled by a single vendor in the long term.
- MPL-2.0 is file-level copyleft; compatible with our MIT code. Added to the deny.toml allowlist.
