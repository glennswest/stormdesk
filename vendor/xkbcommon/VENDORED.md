# xkbcommon, written for stormdesk (#83)

Not a copy of the published crate: a crate of ours with its name and version, so that
`[patch.crates-io]` puts it in the published one's place. MIT, like the rest of stormdesk.

## Why

Smithay 0.7 depends on the `xkbcommon` crate whatever its features are, and that crate links the
libxkbcommon C library. Nothing in stormdesk can turn it off.

## What it does

It offers the part of the crate's API that Smithay calls (contexts, keymaps from names, text or a
client's file, and the state of a keyboard), with the same names, types and meaning, on `kbvm`, the
keymap compiler and state machine in Rust that `stormdesk-platform` already uses. Keymaps are still
the system's (`xkeyboard-config`, data files). What Smithay does not call is not there: a caller
that needs more fails to compile rather than misbehave.

Differences from the C library:

- A keymap from names whose files are missing is an error, as there, but one with unknown layouts or
  options falls back to what `kbvm` makes of them, with an error in the log.
- `get_as_string` gives `kbvm`'s own formatting of the keymap.

Its tests are in `crates/stormdesk-compositor/tests/keymap.rs`, through Smithay.

## When to drop this

When Smithay can be built without the C library.
