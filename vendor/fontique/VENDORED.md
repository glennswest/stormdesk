# fontique 0.12.0, vendored for stormdesk (#65)

This is the fontique 0.12.0 crate as published on crates.io, under its own licence
(Apache-2.0 OR MIT, `LICENSE-APACHE`, `LICENSE-MIT`). stormdesk's `Cargo.toml` patches it in with
`[patch.crates-io]`, because Slint 1.19 depends on fontique 0.12.

## Why

Upstream fontique finds system fonts on Linux and FreeBSD through the fontconfig C library
(`yeslogic-fontconfig-sys`). Slint turns that on whenever it is built with `std`, and nothing in
stormdesk can turn it off. stormdesk's government profile (#65, stormbrowse#22) has no C in its
shipped graph.

## What changed

- `src/backend/fontconf.rs` is new: a Linux and FreeBSD system font backend in Rust. It reads the
  font configuration files (`/etc/fonts/fonts.conf` and what it includes, `FONTCONFIG_FILE`,
  `FONTCONFIG_PATH`) for font directories, aliases, family `<match>` rules and `<selectfont>`
  globs. It scans the directories with fontique's own scanner and picks fallback fonts by checking
  which fonts map a script's sample characters. Its module docs list what it reads and what it
  skips.
- `src/backend/mod.rs` uses it in place of `src/backend/fontconfig.rs`, which is removed.
- `Cargo.toml` no longer depends on `yeslogic-fontconfig-sys`; `roxmltree`, already used by the
  Android backend, is a dependency on Linux and FreeBSD too. `fontconfig-dlopen` remains as an
  empty feature, so crates that name it still resolve.
- The test module of `src/font.rs` is removed: it embeds font files from the upstream repository
  that the published crate does not include, so it cannot build here.
- `.cargo_vcs_info.json`, `Cargo.toml.orig` and `Cargo.lock` from the published crate are dropped.

Nothing else differs from the published crate. stormdesk's `deny.toml` bans
`yeslogic-fontconfig-sys`, so the C binding cannot return through another crate.

## When to drop this

When Slint can be built without fontique's fontconfig dependency (a fontique feature or a Slint
one), remove `vendor/fontique` and the `[patch.crates-io]` entry. The tracking issue is #66.
