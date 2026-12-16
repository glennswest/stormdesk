# ADR-0004: Extensions are Wasm components with declared capabilities

Status: Accepted

## Context
A shell needs third-party applets, desklets and search providers. A scripting runtime with full
access to shell internals is a stability and security problem, and ties the API to internals.

## Decision
- Extensions are WebAssembly components (component model, WASI 0.2+) hosted by wasmtime in
  `stormdesk-ext-host`.
- The API is defined in `wit/stormdesk-extension.wit`, versioned semver. Extensions describe UI
  declaratively (a small widget tree); the host renders it with Slint in the system theme.
- Each extension ships a manifest declaring capabilities (network, clock, system-stats, notifications,
  launch-apps, files:<scope>). The user grants them at install.
- Fuel and memory limits per extension; a misbehaving extension is suspended, not the shell.
- Extension authors can use any language that targets Wasm components (Rust first-class).

## Consequences
- No compatibility with any existing desktop's applet API.
- Rich custom rendering inside extensions is limited to the widget tree plus a canvas primitive.
