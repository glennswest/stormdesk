# Extensions — Spec

Prefix: EXT · Phase: M4

See ADR-0004 and `wit/stormdesk-extension.wit`.

## Requirements
| ID | Level | Phase | Requirement |
|---|---|---|---|
| EXT-001 | MUST | M4 | Extension = directory with `manifest.toml` (id, name, version, kind, api-version, capabilities) and `extension.wasm` (component). |
| EXT-002 | MUST | M4 | Kinds: `applet` (panel slot), `desklet` (desktop layer), `search-provider` (menu). |
| EXT-003 | MUST | M4 | UI is a widget tree returned from `render()`: box, label, icon, button, slider, progress, image, canvas (vector paths). Host renders with theme tokens. |
| EXT-004 | MUST | M4 | Host calls are capability-gated; ungranted calls return `denied` without trapping. |
| EXT-005 | MUST | M4 | Per-extension limits: 64 MiB memory, fuel budget per call; exceeding suspends the extension and notifies the user. |
| EXT-006 | MUST | M4 | Install from a local file or a configured repository; signature verification when a repository key is configured. |
| EXT-007 | MUST | M4 | Settings for an extension are declared in its manifest and appear in the Extensions settings page. |
