# ADR-0017: What we ship is linked with stormrt, not musl

Status: Accepted

## Context
ADR-0016 made the packaged programs static with Rust's musl target. musl is C, and that target brings an
unwinder in C as well, so each program still had C in it, against the owner's "No C or C related" (#102 to
#104). stormrt is the C library in Rust that StormCOS Lite's programs are linked with: std stays as it is,
and its calls end in Rust.

## Decision
- **What we ship is built for `linux-gnu` with stormrt's cargo configuration.** Its linker puts stormrt in the
  C library's place, makes a static program that can be loaded anywhere, and refuses an object that rustc did
  not make.
- **Tag and commit are pinned** in `scripts/stormrt.version`; `scripts/stormrt.sh` builds it. A new version is
  a change like any other, and `drm-test` decides.
- **`drm-test` runs what ships,** as before; `cargo xtask check-static` looks at the finished files.
- **`third-party.txt` lists what stormrt links,** as it is in every program.

## Consequences
- No C is in the packaged programs: not the C library, its maths, the unwinder, nor the C that Rust's
  `compiler_builtins` can bring.
- A dependency that compiles C no longer links. That is meant.
- The runtime needs a nightly compiler, which stormrt pins. Our own code stays on stable.
- `setuid` and its relatives fail in a process with more than one thread. `stormdesk-login` calls them in a
  process that it has just started for that (ADR-0013), before any thread.
- No link-time optimisation: with it, stormrt v0.3.2 cannot unwind, and any panic ends the program (#104).
  `scripts/release.sh` runs a program that panics, built as what ships, before it packages.
- Unit tests run on glibc. What differs shows in `drm-test` only.
