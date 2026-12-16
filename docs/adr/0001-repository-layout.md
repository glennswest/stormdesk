# ADR-0001: Monorepo for the desktop, separate repo for the browser

Status: Accepted

## Context
The desktop has ~10 components that share a private IPC protocol, a theme and a settings schema, and
must release together. The browser shares only the theme and tracks Servo's monthly cadence.

## Decision
- `stormdesk`: one Cargo workspace containing compositor, shell, model, proto, theme, settings,
  daemons, extension host, specs, ADRs and backlog.
- `stormbrowse`: separate repository, created in Phase 5, depending on `stormdesk-theme` as a
  published crate.

## Consequences
- Atomic changes across compositor/shell/proto; one CI; one agent tree and microVM.
- Build times grow; mitigated by per-crate CI jobs and sccache.
- The theme crate must be publishable (no path-only deps).
